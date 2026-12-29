//! PSF Guard's plan, as a person reads it.

use crate::client::{Issued, Report};
use capture_types::{DirectorPlan, PlannedGoal};
use psf_guard_director_core::program::{Recipe, Target};
use std::cmp::Reverse;
use std::collections::BTreeMap;

const MAS_PER_DEGREE: f64 = 3_600_000.0;

/// Why the rig cannot take a goal's frames, if it cannot.
fn problem(target: &Target, has_mount: bool, rotator: bool) -> Option<String> {
    if !has_mount {
        return Some("The camera has no mount to point it".into());
    }
    if rotator {
        return None;
    }
    let angle = f64::from(target.position_angle_mas?) / MAS_PER_DEGREE;
    Some(format!(
        "The plan wants the camera turned to {angle:.1}°, and this rig has no rotator"
    ))
}

/// The plan as it is shown. `report` is what the rig said of its equipment,
/// if it is what the plan is for.
pub(crate) fn shown(issued: &Issued, report: Option<&Report>) -> DirectorPlan {
    let program = &issued.program;
    let projects: BTreeMap<_, _> = issued
        .links
        .iter()
        .map(|link| (&link.goal_id, &link.project_name))
        .collect();
    let targets: BTreeMap<_, _> = program.targets.iter().map(|t| (&t.id, t)).collect();
    let recipes: BTreeMap<_, _> = program.recipes.iter().map(|r| (&r.id, r)).collect();
    let bindings: BTreeMap<_, _> = program.bindings.iter().map(|b| (&b.goal_id, b)).collect();
    let filter = |recipe: &Recipe| {
        let name = report.and_then(|r| r.filter_names.get(&recipe.filter_id));
        name.unwrap_or(&recipe.filter_id).clone()
    };
    let mut wanted: Vec<_> = program.assignment.goals.iter().collect();
    wanted.sort_by_key(|goal| Reverse(goal.priority));
    let goals = wanted.into_iter().filter_map(|goal| {
        let binding = bindings.get(&goal.id)?;
        let target = targets.get(&binding.target_id)?;
        let recipe = recipes.get(&binding.recipe_id)?;
        let place = target.position();
        Some(PlannedGoal {
            id: goal.id.clone(),
            project: projects
                .get(&goal.id)
                .map_or_else(String::new, |p| (*p).clone()),
            target: target.name.clone(),
            ra_hours: place.ra_degrees / 15.0,
            dec_degrees: place.dec_degrees,
            moves: target.track.is_some(),
            angle_degrees: target
                .position_angle_mas
                .map(|a| (f64::from(a) / MAS_PER_DEGREE).rem_euclid(360.)),
            filter: filter(recipe),
            seconds: recipe.exposure_ms as f64 / 1000.0,
            gain: recipe.gain,
            offset: recipe.offset,
            wanted: goal.requested,
            accepted: goal.accepted,
            pending: goal.pending,
            problem: problem(
                target,
                program.configuration.enable_slew_center,
                report.is_some_and(|r| r.rotator),
            ),
        })
    });
    DirectorPlan {
        revision: issued.revision.clone(),
        issued_at_ms: issued.issued_at_ms,
        expires_at_ms: program.assignment.expires_at_ms,
        goals: goals.collect(),
        left_out: issued.omitted.clone(),
    }
}
