//! A routine is a finite checklist. Persist its exact contents before
//! the first operation, then each result before admitting the next one.
use super::*;
use capture_device::operator;
use capture_types::{
    Connection, DeviceState, InvokeRoutine, Routine, RoutineBook, RoutineDuties,
    RoutineHook as Hook, RoutineResult, RoutineRun, RoutineStage as Stage, RoutineState,
    RoutineStep as Step,
};
use std::time::Instant;
use uuid::Uuid;

mod check;
mod execute;

const HISTORY: usize = 16;
type ResultOf<T> = Result<T, DeviceError>;

#[derive(Clone, Default)]
pub(crate) struct Registry(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    book: RoutineBook,
    active: BTreeMap<String, Active>,
    recent: Vec<RoutineRun>,
    interrupted: Vec<RoutineRun>,
    fault: Option<String>,
}

struct Active {
    run: RoutineRun,
    cancel: watch::Sender<bool>,
}

fn persist(rig: &Rig, run: &RoutineRun) -> ResultOf<()> {
    rig.record(JournalRecord::RoutineProgress {
        run: Box::new(run.clone()),
    })
    .map(drop)
    .map_err(|e| DeviceError::Storage(format!("Record routine. {e}")))
}

impl State {
    fn load(rig: &Rig) -> ResultOf<Self> {
        let journal = rig.journal();
        let storage = |e: StoreError| DeviceError::Storage(e.to_string());
        let mut state = Self::default();
        if let Some(entry) = journal.last_of("routines_changed").map_err(storage)?
            && let JournalRecord::RoutinesChanged { book, .. } = entry.record
        {
            state.book = *book;
        }
        for e in journal.latest_routines(HISTORY).map_err(storage)? {
            let JournalRecord::RoutineProgress { run } = e.record else {
                continue;
            };
            let mut run = *run;
            if run.stage.active() {
                run.stage = Stage::Interrupted {
                    reason: "Daemon restarted. Verify equipment".into(),
                };
                persist(rig, &run)?;
            }
            if matches!(run.stage, Stage::Interrupted { .. }) && run.acknowledged_by.is_none() {
                state.interrupted.push(run);
            } else if state.recent.len() < HISTORY {
                state.recent.push(run);
            }
        }
        Ok(state)
    }

    fn readable(&self) -> ResultOf<()> {
        if let Some(reason) = &self.fault {
            return Err(DeviceError::Storage(reason.clone()));
        }
        Ok(())
    }

    fn checked(&self, revision: u64) -> ResultOf<()> {
        self.readable()?;
        if self.book.revision != revision {
            return Err(rejected("Routines changed. Refresh first"));
        }
        Ok(())
    }

    fn ready(&self, camera: &DeviceId) -> ResultOf<()> {
        self.readable()?;
        if self.interrupted.iter().any(|r| &r.camera == camera) {
            return Err(rejected("Check the interrupted routine first"));
        }
        if self.active.values().any(|a| {
            &a.run.camera == camera && !matches!(a.run.hook, Some(Hook::Unsafe | Hook::Safe))
        }) {
            return Err(rejected("Finish the routine first"));
        }
        Ok(())
    }

    fn show(&self, runs: &ExposureRuns, book: RoutineBook) -> RoutineState {
        RoutineState {
            duties: check::duties(&runs.rig, &book, &runs.focus),
            book,
            active: self.active.values().map(|a| a.run.clone()).collect(),
            recent: self.recent.clone(),
            interrupted: self.interrupted.clone(),
        }
    }

    fn remember(&mut self, run: RoutineRun) {
        self.recent.insert(0, run);
        self.recent.truncate(HISTORY);
    }
}

impl Registry {
    pub(super) fn restore(rig: &Rig) -> Self {
        let state = State::load(rig).unwrap_or_else(|e| {
            tracing::error!(error=%e,"Routine history unavailable");
            State {
                fault: Some(format!("Check routine history. {e}")),
                ..Default::default()
            }
        });
        Self(Arc::new(Mutex::new(state)))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn manual_active(&self) -> bool {
        self.lock().active.values().any(|a| a.run.hook.is_none())
    }

    fn available(&self, camera: &DeviceId) -> ResultOf<RoutineBook> {
        let state = self.lock();
        state.ready(camera)?;
        Ok(state.book.clone())
    }
}

impl ExposureRuns {
    pub fn routines(&self) -> ResultOf<RoutineState> {
        let state = self.routines.lock();
        state.readable()?;
        Ok(state.show(self, state.book.clone()))
    }

    pub fn check_routines(&self, book: RoutineBook) -> ResultOf<RoutineState> {
        let state = self.routines.lock();
        state.checked(book.revision)?;
        self.validate_routines(&book)?;
        Ok(state.show(self, book))
    }

    /// The caller serializes this with Guard plan admission.
    pub fn save_routines(&self, mut book: RoutineBook) -> ResultOf<RoutineState> {
        let runs = lock(&self.runs);
        if runs.values().any(|k| !k.run.stage.ended()) {
            return Err(rejected("End the run before editing routines"));
        }
        let mut state = self.routines.lock();
        state.checked(book.revision)?;
        if !state.active.is_empty() {
            return Err(rejected("Finish the routine first"));
        }
        self.validate_routines(&book)?;
        book.revision = book
            .revision
            .checked_add(1)
            .ok_or_else(|| rejected("Out of routine revisions"))?;
        self.rig
            .record(JournalRecord::RoutinesChanged {
                book: Box::new(book.clone()),
                actor: operator::current(),
            })
            .map_err(|e| DeviceError::Storage(format!("Save routines. {e}")))?;
        state.book = book.clone();
        Ok(state.show(self, book))
    }

    pub fn acknowledge_routine(&self, id: &str) -> ResultOf<RoutineRun> {
        let mut state = self.routines.lock();
        let index = state
            .interrupted
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| rejected("No such interrupted routine"))?;
        let mut run = state.interrupted[index].clone();
        run.acknowledged_by = Some(operator::current());
        persist(&self.rig, &run)?;
        state.interrupted.remove(index);
        state.remember(run.clone());
        Ok(run)
    }

    pub fn cancel_routine(&self, id: &str) -> ResultOf<RoutineRun> {
        let mut state = self.routines.lock();
        let active = state
            .active
            .get_mut(id)
            .ok_or_else(|| rejected("Routine already finished"))?;
        active.cancel.send_replace(true);
        active.run.stage = Stage::Cancelling {};
        persist(&self.rig, &active.run)?;
        Ok(active.run.clone())
    }
}
