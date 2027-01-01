//! Whether PSF Guard's newest plan asks for something else than the work the
//! rig has.
//!
//! PSF Guard makes a new plan whenever a frame arrives or is judged. The rig
//! counts its own frames, so that alone is no reason to leave its work.

use crate::client::Issued;
use psf_guard_director_core::Goal;
use psf_guard_director_core::moon::{light::MoonlightResponse, rule::MoonlightRule};
use psf_guard_director_core::program::{Recipe, Target};
use psf_guard_director_core::windows::{Interval, MeridianOverride};
use std::cmp::Reverse;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Same,
    /// It wants more frames of what the rig has done, as some were no good.
    More,
    /// It wants something else.
    Other,
}

/// What a goal asks of the rig, whatever is done of it.
#[derive(PartialEq)]
struct Asked<'a> {
    id: &'a str,
    /// Goals as urgent as each other have the same place in the order.
    place: usize,
    requested: u32,
    windows: Vec<Interval>,
    meridian: Option<MeridianOverride>,
    target: Target,
    recipe: Recipe,
}

/// Frames that are neither accepted nor waiting to be judged.
pub(crate) fn owed(goal: &Goal, saved: u32) -> u32 {
    let there = u64::from(goal.accepted) + u64::from(goal.pending) + u64::from(saved);
    u32::try_from(u64::from(goal.requested).saturating_sub(there)).unwrap_or(0)
}

/// The goals of a plan that `counts` says are not done.
fn asked<'a>(
    issued: &'a Issued,
    counts: impl Fn(&Goal) -> bool,
    span: Interval,
) -> Option<Vec<Asked<'a>>> {
    let program = &issued.program;
    let mut goals: Vec<_> = program.assignment.goals.iter().collect();
    goals.retain(|goal| counts(goal));
    goals.sort_by_key(|goal| (Reverse(goal.priority), &goal.id));
    let (mut place, mut priority) = (0, None);
    let mut all = Vec::new();
    for goal in goals {
        if priority.is_some_and(|before| before != goal.priority) {
            place += 1;
        }
        priority = Some(goal.priority);
        let binding = program.bindings.iter().find(|b| b.goal_id == goal.id)?;
        let target = program.targets.iter().find(|t| t.id == binding.target_id)?;
        let recipe = program.recipes.iter().find(|r| r.id == binding.recipe_id)?;
        let mut target = target.clone();
        // a comet's track begins anew with each plan
        if target.track.as_ref().is_some() {
            target.track = Some(Vec::new());
            (target.icrs_ra_mas, target.icrs_dec_mas) = (0, 0);
        }
        let recipe = Recipe {
            id: String::new(),
            // PSF Guard measures the response again as frames arrive, and
            // the next work uses it. Only another limit is another wish.
            moonlight: recipe.moonlight.map(|rule| MoonlightRule {
                response: MoonlightResponse {
                    moonlight: 0.0,
                    sky: 0.0,
                },
                ..rule
            }),
            ..recipe.clone()
        };
        let clipped = goal.eligible_windows.iter().map(|w| Interval {
            start_ms: w.start_ms.max(span.start_ms),
            end_ms: w.end_ms.min(span.end_ms),
        });
        all.push(Asked {
            id: &goal.id,
            place,
            requested: goal.requested,
            windows: clipped.filter(|w| w.start_ms < w.end_ms).collect(),
            meridian: goal.meridian_avoidance,
            target,
            recipe,
        });
    }
    Some(all)
}

/// Compares the rig's work with a plan made since. `saved` are the frames of
/// each goal taken for the work, which the plan counts.
pub(crate) fn change(
    work: &Issued,
    plan: &Issued,
    saved: &BTreeMap<String, u32>,
    now_ms: u64,
    received_at_ms: u64,
) -> Change {
    let same_rig = work.program.configuration == plan.program.configuration
        && work.rig.site == plan.rig.site
        && work.rig.horizon == plan.rig.horizon
        && work.rig.limits == plan.rig.limits;
    if !same_rig {
        return Change::Other;
    }
    let left = |goal: &Goal| owed(goal, saved.get(&goal.id).copied().unwrap_or(0));
    let goals = &work.program.assignment.goals;
    let done = |id: &str| goals.iter().any(|g| g.id == id && left(g) == 0);
    let span = Interval {
        // The program can be refreshed while the decision waits for
        // a ledger or coordinator lock. Its window may start after the
        // earlier clock sample. Only compare time remaining at receipt.
        start_ms: now_ms.max(received_at_ms),
        end_ms: (work.program.assignment.expires_at_ms).min(plan.program.assignment.expires_at_ms),
    };
    // what the rig is done with is no difference until nothing else is left
    let had = asked(work, |goal| left(goal) > 0, span);
    let has = asked(plan, |goal| owed(goal, 0) > 0 && !done(&goal.id), span);
    let (Some(had), Some(has)) = (had, has) else {
        return Change::Other;
    };
    let wants = |issued: &Issued, asked: &[Asked]| {
        let all = issued.program.observing_preferences.as_ref();
        let all = all.map(|p| p.for_goals()).unwrap_or_default();
        let of = asked.iter().map(|goal| all.get(goal.id).cloned());
        of.collect::<Vec<_>>()
    };
    if had != has || wants(work, &had) != wants(plan, &has) {
        return Change::Other;
    }
    let more = plan.program.assignment.goals.iter().any(|goal| {
        let had = goals.iter().find(|g| g.id == goal.id);
        had.is_some_and(|had| owed(goal, 0) > left(had))
    });
    match more {
        true => Change::More,
        false => Change::Same,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const NOW: u64 = 1_000_000;

    fn goal(id: &str, priority: u32, accepted: u32, pending: u32) -> Value {
        json!({
            "id": id, "priority": priority, "requested": 10, "accepted": accepted,
            "pending": pending, "attempts_remaining": 9, "exposure_ms": 60_000,
            "overhead_ms": 0, "eligible_windows": [{ "start_ms": 1, "end_ms": 90_000_000 }],
            "transits": null,
        })
    }

    fn plan(goals: &[Value]) -> Value {
        let ids: Vec<_> = goals.iter().map(|g| g["id"].clone()).collect();
        let targets = ids.iter().map(|id| {
            json!({ "id": id, "name": id, "icrs_ra_mas": 1, "icrs_dec_mas": 2,
                    "position_angle_mas": null })
        });
        let bindings = ids
            .iter()
            .map(|id| json!({ "goal_id": id, "target_id": id, "recipe_id": "recipe" }));
        json!({
            "coordinator_instance_id": uuid::Uuid::nil(), "catalog_id": uuid::Uuid::nil(),
            "rig_id": uuid::Uuid::nil(), "revision": "1", "issued_at_ms": 1,
            "program": {
                "schema_version": 1,
                "assignment": {
                    "id": "a", "revision": 1, "rig_id": "rig", "configuration_id": "c",
                    "valid_from_ms": 1, "expires_at_ms": 90_000_000, "goals": goals,
                },
                "configuration": {
                    "rig_id": "rig", "id": "c", "camera_id": "camera", "filter_wheel_id": null,
                    "filters": [{ "id": "only", "position": null }],
                    "binning_modes": [{ "x": 1, "y": 1 }], "readout_modes": [0],
                    "gain": { "support": "unsupported" }, "offset": { "support": "unsupported" },
                    "exposure_min_ms": 1, "exposure_max_ms": 60_000,
                    "enable_slew_center": true, "dither_every": 0,
                },
                "targets": targets.collect::<Vec<_>>(),
                "recipes": [{
                    "id": "recipe", "exposure_ms": 60_000, "filter_id": "only",
                    "binning": { "x": 1, "y": 1 }, "gain": null, "offset": null,
                    "readout_mode": 0, "dither_override": null,
                }],
                "bindings": bindings.collect::<Vec<_>>(),
            },
            "links": [],
            "rig": {
                "profile_revision": 1, "site": null, "horizon": { "mode": "fixed_minimum" },
                "limits": {
                    "minimum_altitude_degrees": 20.0, "maximum_altitude_degrees": 90.0,
                    "meridian_exclusion": { "before_ms": 0, "after_ms": 0 },
                },
            },
        })
    }

    fn compare(work: &Value, plan: &Value, saved: &[(&str, u32)]) -> Change {
        let read = |value: &Value| serde_json::from_value::<Issued>(value.clone()).unwrap();
        let saved = saved.iter().map(|(id, n)| ((*id).to_owned(), *n));
        change(&read(work), &read(plan), &saved.collect(), NOW, NOW)
    }

    #[test]
    fn frames_that_arrive_or_are_judged_change_nothing() {
        let work = plan(&[goal("a", 5, 0, 0), goal("b", 3, 2, 0)]);
        assert_eq!(compare(&work, &work, &[]), Change::Same);
        let mut later = plan(&[goal("a", 50, 1, 2), goal("b", 30, 2, 0)]);
        later["program"]["assignment"]["valid_from_ms"] = json!(500_000);
        later["program"]["assignment"]["expires_at_ms"] = json!(90_500_000);
        for goal in later["program"]["assignment"]["goals"]
            .as_array_mut()
            .unwrap()
        {
            goal["eligible_windows"] = json!([{ "start_ms": 500_000, "end_ms": 90_500_000 }]);
        }
        assert_eq!(compare(&work, &later, &[("a", 3)]), Change::Same);
        // the plan leaves out what is done
        let rest = plan(&[goal("b", 3, 2, 0)]);
        assert_eq!(compare(&work, &rest, &[("a", 10)]), Change::Same);
    }

    #[test]
    fn a_refresh_between_the_decision_and_lock_does_not_retire_the_work() {
        let old = plan(&[goal("a", 3, 0, 0)]);
        let mut new = plan(&[goal("a", 3, 0, 1)]);
        // The receipt refresh completed while the session was reading
        // its ledger. Guard starts its refreshed window at issuance.
        new["issued_at_ms"] = json!(NOW + 5);
        let assignment = &mut new["program"]["assignment"];
        assignment["valid_from_ms"] = json!(NOW + 5);
        let start = &mut assignment["goals"][0]["eligible_windows"][0]["start_ms"];
        *start = json!(NOW + 5);
        let work: Issued = serde_json::from_value(old).unwrap();
        let saved = BTreeMap::from([("a".into(), 1)]);
        let compare = |value: Value| {
            change(
                &work,
                &serde_json::from_value(value).unwrap(),
                &saved,
                NOW,
                NOW + 7,
            )
        };
        assert_eq!(compare(new.clone()), Change::Same);
        // Delaying the start beyond local receipt still changes work.
        new["program"]["assignment"]["goals"][0]["eligible_windows"][0]["start_ms"] =
            json!(NOW + 8);
        assert_eq!(compare(new), Change::Other);
    }

    #[test]
    fn frames_that_were_no_good_are_taken_again() {
        let work = plan(&[goal("a", 5, 0, 0), goal("b", 3, 2, 0)]);
        let judged = plan(&[goal("a", 5, 7, 0), goal("b", 3, 2, 0)]);
        assert_eq!(compare(&work, &judged, &[("a", 10)]), Change::More);
        assert_eq!(compare(&work, &judged, &[("a", 9)]), Change::More);
    }

    #[test]
    fn a_new_measurement_of_moonlight_is_no_change_and_a_new_limit_is() {
        let with = |moonlight: f64, limit: f64| {
            let mut plan = plan(&[goal("a", 5, 0, 0)]);
            plan["program"]["recipes"][0]["moonlight"] =
                json!({ "response": { "moonlight": moonlight, "sky": 0.9 }, "limit": limit });
            plan
        };
        let work = with(1.2, 3.0);
        assert_eq!(compare(&work, &with(1.3, 3.0), &[]), Change::Same);
        assert_eq!(compare(&work, &with(1.2, 2.0), &[]), Change::Other);
        let none = plan(&[goal("a", 5, 0, 0)]);
        assert_eq!(compare(&work, &none, &[]), Change::Other);
    }

    #[test]
    fn another_wish_is_a_change() {
        let work = plan(&[goal("a", 5, 0, 0), goal("b", 3, 2, 0)]);
        let fewer = plan(&[goal("b", 3, 2, 0)]);
        assert_eq!(compare(&work, &fewer, &[]), Change::Other);
        let more = plan(&[goal("a", 5, 0, 0), goal("b", 3, 2, 0), goal("c", 1, 0, 0)]);
        assert_eq!(compare(&work, &more, &[]), Change::Other);
        let turned = plan(&[goal("a", 2, 0, 0), goal("b", 3, 2, 0)]);
        assert_eq!(compare(&work, &turned, &[]), Change::Other);
        for (path, value) in [
            ("/program/assignment/goals/0/requested", json!(11)),
            (
                "/program/assignment/goals/0/eligible_windows",
                json!([{ "start_ms": 1, "end_ms": 2_000_000 }]),
            ),
            ("/program/targets/0/icrs_ra_mas", json!(7)),
            ("/program/recipes/0/exposure_ms", json!(30_000)),
            ("/rig/limits/minimum_altitude_degrees", json!(30.0)),
        ] {
            let mut other = work.clone();
            *other.pointer_mut(path).unwrap() = value;
            assert_eq!(compare(&work, &other, &[]), Change::Other, "{path}");
        }
    }
}
