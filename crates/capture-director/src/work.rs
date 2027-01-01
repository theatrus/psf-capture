//! One piece of work PSF Guard gave the rig: the plan as it was then, and
//! the ledger of what was done of it.
//!
//! PSF Guard's own planner picks each frame from these two, so the rig goes
//! on when PSF Guard cannot be reached. Every operation and every frame is
//! in the ledger before it begins, and how it ended after it did. That is
//! what PSF Guard is told, and what a restart reads.

use crate::client::{Issued, Limits};
use capture_types::{DeviceId, JournalEntry, JournalRecord};
use psf_guard_director_core::geometry::{Constraints, GoalLimits, MoonlightCost, RigConstraints};
use psf_guard_director_core::night::planning_orientation;
use psf_guard_director_core::preparation::{Command, Completion, Estimates, Next, Outcome};
use psf_guard_director_core::program::{BoundProgram, LocalState, ResolvedGoal};
use psf_guard_director_core::visibility::Site;
use psf_guard_director_core::{Assignment, Decision, Safety, State};
use psf_guard_director_ledger::preparation::Event;
use psf_guard_director_ledger::{Evidence, ExecutionEvent, Ledger, Reservation};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use uuid::Uuid;

/// Where work is kept, inside the data folder.
const FOLDER: &str = "plans";
/// How many events PSF Guard takes at a time, and how many operations.
const EVENTS: usize = 256;
const OPERATIONS: usize = 32;
/// How long a look at the rig is good for, in milliseconds. The planner is
/// asked again before each step, so this only has to outlast the asking.
const LOOK_MS: u64 = 120_000;
/// The longest reason the ledger takes, in bytes.
const LONGEST_REASON: usize = 128;

/// Why the ledger did not take something.
#[derive(Debug, thiserror::Error)]
#[error("The plan's ledger: {0}")]
pub(crate) struct Broken(String);

impl From<psf_guard_director_ledger::Error> for Broken {
    fn from(e: psf_guard_director_ledger::Error) -> Self {
        Self(format!("{e:?}"))
    }
}

type Result<T> = std::result::Result<T, Broken>;

/// What a restart opens the ledger with, which has to be the same.
#[derive(Serialize, Deserialize)]
struct Given {
    issued: Issued,
    constraints: Constraints,
}

pub(crate) struct Work {
    pub(crate) id: Uuid,
    pub(crate) issued: Issued,
    pub(crate) constraints: Constraints,
    program: BoundProgram,
    pub(crate) ledger_id: Uuid,
    ledger: Mutex<Ledger>,
    // Fields drop in declaration order. Close SQLite before deleting
    // its file, including when a reader outlives the coordinator call.
    cleanup: RetiredFiles,
}

#[derive(Default)]
struct RetiredFiles(OnceLock<(PathBuf, Uuid)>);

impl Drop for RetiredFiles {
    fn drop(&mut self) {
        if let Some((folder, id)) = self.0.take() {
            Work::delete_files(&folder, id);
        }
    }
}

/// A text as the ledger takes one: printable, and without spaces.
fn reason(text: &str) -> String {
    let kept = text.trim().chars().map(|c| match c {
        c if c.is_ascii_graphic() => c,
        _ => '_',
    });
    let mut kept: String = kept.collect();
    kept.truncate(LONGEST_REASON);
    match kept.is_empty() {
        true => "unknown".into(),
        false => kept,
    }
}

/// How an operation or a frame ended that did not succeed.
pub(crate) enum Miss {
    /// It is known to have done nothing more.
    Failed(String),
    /// Nobody knows.
    Uncertain(String),
}

fn constraints(rig: &Limits, assignment: &Assignment, site: Site) -> Constraints {
    let limits = &rig.limits;
    let goal = |goal_id: &String| GoalLimits {
        goal_id: goal_id.clone(),
        // the plan has no limits of a project's own
        minimum_altitude_degrees: limits.minimum_altitude_degrees,
        maximum_altitude_degrees: limits.maximum_altitude_degrees,
        horizon_offset_degrees: 0.0,
    };
    Constraints {
        schema_version: psf_guard_director_core::geometry::CONSTRAINTS_VERSION,
        rig: RigConstraints {
            rig_id: assignment.rig_id.clone(),
            configuration_id: assignment.configuration_id.clone(),
            revision: rig.profile_revision.max(1),
            site,
            orientation: planning_orientation(assignment.valid_from_ms, assignment.expires_at_ms),
            horizon: rig.horizon.clone(),
            minimum_altitude_degrees: limits.minimum_altitude_degrees,
            maximum_altitude_degrees: limits.maximum_altitude_degrees,
            meridian_exclusion: limits.meridian_exclusion,
        },
        goals: assignment.goals.iter().map(|g| goal(&g.id)).collect(),
    }
}

fn state(constraints: &Constraints, now_ms: u64, dawn_ms: Option<u64>) -> State {
    State {
        rig_id: constraints.rig.rig_id.clone(),
        configuration_id: constraints.rig.configuration_id.clone(),
        now_ms,
        conditions_valid_until_ms: now_ms + LOOK_MS,
        completion_deadline_ms: dawn_ms,
        // Nothing asks for a frame while the rig's own monitors, or who
        // stays with it, do not say so.
        safety: Safety::Safe,
        at_boundary: true,
        operator_stop: false,
        meridian_exclusion: constraints.rig.meridian_exclusion,
    }
}

impl Work {
    fn files(folder: &Path, id: Uuid) -> (PathBuf, PathBuf) {
        let folder = folder.join(FOLDER);
        (
            folder.join(format!("{id}.json")),
            folder.join(format!("{id}.ledger")),
        )
    }

    /// Keeps new work, on the disk before anything is done of it.
    pub(crate) fn keep(
        folder: &Path,
        id: Uuid,
        issued: Issued,
        site: Site,
        now_ms: u64,
    ) -> std::result::Result<Self, String> {
        let unkept = |e: &dyn std::fmt::Display| format!("The plan could not be kept: {e}");
        let (file, _) = Self::files(folder, id);
        let inside = folder.join(FOLDER);
        std::fs::create_dir_all(&inside).map_err(|e| unkept(&e))?;
        let given = Given {
            constraints: constraints(&issued.rig, &issued.program.assignment, site),
            issued,
        };
        let text = serde_json::to_vec(&given).map_err(|e| unkept(&e))?;
        let mut temporary = tempfile::NamedTempFile::new_in(&inside).map_err(|e| unkept(&e))?;
        let written = temporary.write_all(&text);
        let synced = written.and_then(|()| temporary.as_file().sync_all());
        synced.map_err(|e| unkept(&e))?;
        temporary.persist(file).map_err(|e| unkept(&e))?;
        Self::open(folder, id, now_ms)
    }

    /// Opens what [`Work::keep`] kept.
    pub(crate) fn open(folder: &Path, id: Uuid, now_ms: u64) -> std::result::Result<Self, String> {
        let unread = |e: &dyn std::fmt::Display| format!("The plan cannot be read: {e}");
        let (file, ledger) = Self::files(folder, id);
        let text = std::fs::read(file).map_err(|e| unread(&e))?;
        let Given {
            issued,
            constraints,
        } = serde_json::from_slice(&text).map_err(|e| unread(&e))?;
        let state = state(&constraints, now_ms, None);
        let odd = |e: &dyn std::fmt::Debug| format!("This rig cannot carry the plan out: {e:?}");
        let program = BoundProgram::new(issued.program.clone(), &state).map_err(|e| odd(&e))?;
        // the ledger takes no relative path
        let ledger = std::path::absolute(ledger).map_err(|e| unread(&e))?;
        let (plan, limits) = (issued.program.clone(), constraints.clone());
        let ledger = Ledger::open_geometry(&ledger, plan, limits, state).map_err(|e| odd(&e))?;
        let ledger_id = ledger.info().ledger_id;
        Ok(Self {
            id,
            issued,
            constraints,
            program,
            ledger_id: ledger_id.parse().map_err(|e| unread(&e))?,
            ledger: Mutex::new(ledger),
            cleanup: RetiredFiles::default(),
        })
    }

    /// Deletes what was kept of it, once PSF Guard has all of it.
    pub(crate) fn forget(folder: &Path, id: Uuid, loaded: Option<&Self>) {
        if let Some(work) = loaded.filter(|work| work.id == id) {
            work.cleanup.0.get_or_init(|| (folder.to_owned(), id));
        } else {
            Self::delete_files(folder, id);
        }
    }

    fn delete_files(folder: &Path, id: Uuid) {
        let (file, ledger) = Self::files(folder, id);
        for file in [file, ledger] {
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    tracing::warn!(file = %file.display(), error = %e, "an old plan stays");
                }
                _ => {}
            }
        }
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn state(&self, now_ms: u64, dawn_ms: u64) -> State {
        state(&self.constraints, now_ms, Some(dawn_ms))
    }

    pub(crate) fn assignment(&self) -> &Assignment {
        &self.issued.program.assignment
    }

    pub(crate) fn goal(&self, id: &str) -> Result<ResolvedGoal<'_>> {
        let found = self.program.resolve(id);
        found.map_err(|e| Broken(format!("{e:?}")))
    }

    /// Quota covered for this assignment, subject to Guard's later grades.
    /// Several goals (often different filters) can share one target.
    pub(crate) fn target_covered(&self, target: &str) -> Result<bool> {
        let saved = self.saved()?;
        let mut found = false;
        for goal in &self.assignment().goals {
            if self.goal(&goal.id)?.target.id == target {
                found = true;
                if crate::changed::owed(goal, saved.get(&goal.id).copied().unwrap_or_default()) > 0
                {
                    return Ok(false);
                }
            }
        }
        Ok(found)
    }

    /// What PSF Guard's planner says is next.
    pub(crate) fn next(
        &self,
        now_ms: u64,
        dawn_ms: u64,
        skip_target: Option<&str>,
    ) -> Result<Decision> {
        let state = self.state(now_ms, dawn_ms);
        let mut deferred = Vec::new();
        if let Some(target) = skip_target {
            // A target can have several filters and several goals.
            for goal in &self.assignment().goals {
                if self.goal(&goal.id)?.target.id == target {
                    deferred.push(goal.id.clone());
                }
            }
        }
        Ok(self
            .ledger()
            .evaluate_except(state, &self.constraints, deferred)?)
    }

    /// What moonlight costs the goals the last [`Self::next`] chose from.
    pub(crate) fn moonlight_costs(&self, now_ms: u64, dawn_ms: u64) -> Result<Vec<MoonlightCost>> {
        let state = self.state(now_ms, dawn_ms);
        Ok(self.ledger().moonlight_costs(state)?)
    }

    /// Begins to get ready for a frame. False if the planner would rather
    /// not after all, with the time that takes counted.
    pub(crate) fn begin(
        &self,
        id: &str,
        goal_id: &str,
        local: LocalState,
        estimates: Estimates,
        (now_ms, dawn_ms): (u64, u64),
    ) -> Result<bool> {
        use psf_guard_director_core::geometry::Error::Preparation;
        use psf_guard_director_core::preparation::Error::NotSelected;
        use psf_guard_director_ledger::Error;
        let state = self.state(now_ms, dawn_ms);
        let begun = self.ledger().begin_geometry_preparation(
            id,
            goal_id,
            local,
            estimates,
            state,
            &self.constraints,
        );
        match begun {
            Ok(begun) => Ok(begun.created),
            Err(Error::Preparation(NotSelected) | Error::Geometry(Preparation(NotSelected))) => {
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// What to do next for the frame.
    pub(crate) fn advance(&self, id: &str, (now_ms, dawn_ms): (u64, u64)) -> Result<Next> {
        let state = self.state(now_ms, dawn_ms);
        let configuration = &self.issued.program.configuration;
        Ok(self.ledger().advance_geometry_preparation(
            id,
            state,
            configuration,
            &self.constraints,
        )?)
    }

    /// Says how an operation went.
    pub(crate) fn completed(
        &self,
        command: &Command,
        now_ms: u64,
        elapsed_ms: u64,
        ended: std::result::Result<(), Miss>,
    ) -> Result<()> {
        let outcome = match ended {
            Ok(()) => Outcome::Succeeded,
            Err(Miss::Failed(why)) => Outcome::Failed {
                reason: reason(&why),
            },
            Err(Miss::Uncertain(why)) => Outcome::Uncertain {
                reason: reason(&why),
            },
        };
        self.ledger().complete_preparation(Completion {
            preparation_id: command.preparation_id.clone(),
            ordinal: command.ordinal,
            ended_at_ms: now_ms,
            elapsed_ms,
            outcome,
        })?;
        Ok(())
    }

    /// Gives a frame up before it was begun.
    pub(crate) fn close(&self, id: &str) -> Result<()> {
        self.ledger().close_preparation(id)?;
        Ok(())
    }

    /// Writes down that a frame is about to be exposed. False if it must
    /// not be.
    pub(crate) fn reserve(
        &self,
        id: &str,
        capture_id: &str,
        (now_ms, dawn_ms): (u64, u64),
    ) -> Result<bool> {
        let state = self.state(now_ms, dawn_ms);
        let configuration = &self.issued.program.configuration;
        let reserved = self.ledger().reserve_geometry_prepared(
            id,
            capture_id,
            state,
            configuration,
            &self.constraints,
        )?;
        Ok(matches!(reserved, Reservation::Created(_)))
    }

    /// Says how a frame ended that was reserved.
    pub(crate) fn exposed(
        &self,
        capture_id: &str,
        elapsed_ms: u64,
        ended: std::result::Result<(), Miss>,
    ) -> Result<()> {
        let evidence = match ended {
            // PSF Guard knows the image by the same id
            Ok(()) => Evidence::Saved {
                image_id: capture_id.into(),
                elapsed_ms,
            },
            Err(Miss::Failed(why)) => Evidence::Failed {
                reason: reason(&why),
            },
            Err(Miss::Uncertain(why)) => Evidence::Uncertain {
                reason: reason(&why),
            },
        };
        self.ledger().record(capture_id, evidence)?;
        Ok(())
    }

    /// Whether everything that was begun is known to have ended. If not,
    /// the planner gives no more frames of this work.
    pub(crate) fn clean(&self) -> Result<bool> {
        let mut ledger = self.ledger();
        Ok(ledger.unresolved_attempt()?.is_none() && ledger.active_preparation()?.is_none())
    }

    /// Ends what a daemon left behind that did not stop in good order.
    /// `saved` are the frames of `camera` in the journal, the newest first.
    /// Returns the frame that is on the disk after all.
    pub(crate) fn recover(
        &self,
        camera: Option<&DeviceId>,
        saved: &[JournalEntry],
        now_ms: u64,
    ) -> Result<Option<Recovered>> {
        const WHY: &str = "the daemon stopped";
        let left = self.ledger().unresolved_attempt()?;
        let mut found = None;
        if let Some(attempt) = left.filter(|a| a.evidence == Evidence::Reserved) {
            // Only the reserved UUID identifies a managed light. Operator
            // frames may have been saved on this camera in the meantime.
            // For a legacy journal without frame metadata, retain its old
            // recovery path when no tagged file can be found.
            let candidates = saved.iter().rev().filter(|e| {
                e.at_ms >= attempt.reserved_at_ms
                    && e.device.is_some()
                    && e.device.as_ref() == camera
            });
            let frame = candidates
                .clone()
                .find(|e| {
                    matches!(&e.record,
                JournalRecord::FrameSaved{frame:Some(frame),..}
                if frame.plan_capture_id.as_deref()==Some(attempt.capture_id.as_str()))
                })
                .or_else(|| {
                    candidates
                        .into_iter()
                        .find(|e| matches!(e.record, JournalRecord::FrameSaved { frame: None, .. }))
                });
            let ended = match frame {
                Some(_) => Ok(()),
                None => Err(Miss::Uncertain(WHY.into())),
            };
            let at_ms = frame.map_or(now_ms, |f| f.at_ms);
            let elapsed_ms = at_ms.saturating_sub(attempt.reserved_at_ms);
            self.exposed(&attempt.capture_id, elapsed_ms, ended)?;
            if let Some(JournalRecord::FrameSaved { file, sha256, .. }) = frame.map(|f| &f.record) {
                let resolved = self.goal(&attempt.goal_id)?;
                found = Some(Recovered {
                    target: resolved.target.name.clone(),
                    goal_id: attempt.goal_id,
                    capture_id: attempt.capture_id,
                    file: file.clone(),
                    sha256: sha256.clone(),
                });
            }
        }
        let left = self.ledger().active_preparation()?;
        if let Some(left) = left {
            match &left.pending {
                Some(command) => {
                    self.completed(command, now_ms, 0, Err(Miss::Uncertain(WHY.into())))?;
                }
                None => self.close(&left.preparation_id)?,
            }
        }
        Ok(found)
    }

    /// What PSF Guard has to be told of the frames after `cursor`, a page
    /// at a time.
    pub(crate) fn events(&self, cursor: u64) -> Result<Vec<ExecutionEvent>> {
        Ok(self.ledger().events_after(cursor, EVENTS)?)
    }

    /// The same for the operations before them.
    pub(crate) fn operations(&self, cursor: u64) -> Result<Vec<Event>> {
        Ok(self.ledger().preparation_events_after(cursor, OPERATIONS)?)
    }

    /// How many frames of each goal were saved.
    pub(crate) fn saved(&self) -> Result<BTreeMap<String, u32>> {
        let (mut saved, mut cursor) = (BTreeMap::new(), 0);
        loop {
            let events = self.events(cursor)?;
            let Some(last) = events.last() else {
                return Ok(saved);
            };
            cursor = last.sequence;
            for event in &events {
                if matches!(event.attempt.evidence, Evidence::Saved { .. }) {
                    *saved.entry(event.attempt.goal_id.clone()).or_default() += 1;
                }
            }
        }
    }

    /// The number of the last event, which closes the work.
    pub(crate) fn last_event(&self) -> Result<u64> {
        let mut cursor = 0;
        while let Some(last) = self.events(cursor)?.last() {
            cursor = last.sequence;
        }
        Ok(cursor)
    }
}

/// A frame that was on the disk when the daemon stopped, but not yet in the
/// ledger.
pub(crate) struct Recovered {
    pub(crate) capture_id: String,
    pub(crate) goal_id: String,
    pub(crate) target: String,
    pub(crate) file: String,
    pub(crate) sha256: String,
}
