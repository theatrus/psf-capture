//! A night in which the Moon rises. This binary owns the simulated clock.
#[allow(dead_code)]
mod bench;
mod fake;

use bench::{Bench, MOUNT, goals};
use capture_director::Timing;
use capture_store::advance_to;
use capture_types::*;
use serde_json::json;
use std::time::Duration;

const HOUR: u64 = 3_600_000;
/// 2026-10-30 18:00 UTC, four days past full Moon.
const DUSK: u64 = 1_793_383_200_000;

fn frames(b: &Bench) -> Vec<String> {
    let entries = b.rig.journal().recent(None, 50_000).unwrap();
    let goal = |record| match record {
        JournalRecord::PlanFrame { goal_id, .. } => Some(goal_id),
        _ => None,
    };
    entries
        .into_iter()
        .rev()
        .filter_map(|e| goal(e.record))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn oiii_while_the_moon_is_down_and_ha_while_it_is_up() {
    advance_to(DUSK - HOUR);
    let timing = Timing {
        night: Some((DUSK, DUSK + 12 * HOUR)),
        look: Duration::from_millis(150),
        ..bench::all_night()
    };
    // One field, always up, through two filters that are equally urgent.
    let field = fake::Goal {
        place: (330.0, 75.0),
        priority: 50,
        ..goals().remove(0)
    };
    let wanted = vec![
        fake::Goal {
            id: "ha",
            filter: 2,
            requested: 2,
            ..field.clone()
        },
        fake::Goal {
            id: "oiii",
            filter: 1,
            requested: 200,
            ..field
        },
    ];
    let b = Bench::build(MOUNT, timing, wanted, false, false).await;
    {
        let mut said = b.guard.said();
        let rule = |moonlight: f64| json!({ "response": { "moonlight": moonlight, "sky": 0.9 } });
        said.cameras.insert("ha", json!({ "moonlight": rule(0.4) }));
        let mut limited = rule(1.2);
        limited["limit"] = json!(1.5);
        said.cameras.insert("oiii", json!({ "moonlight": limited }));
        said.revision += 1;
    }
    b.director.refresh().await.unwrap();
    b.director.start(PlanStart { attended: true }).unwrap();

    advance_to(DUSK + 60_000);
    let dark = b.until(|r| r.taken >= 2).await;
    assert_eq!(dark.choice, None);
    assert!(frames(&b).iter().all(|goal| goal == "oiii"));

    advance_to(DUSK + 9 * HOUR);
    let moonlit = b.until(|r| r.choice.is_some()).await;
    let choice = moonlit.choice.unwrap();
    assert!(
        choice.starts_with("Moonlight costs ")
            && choice.contains("× for R now, over its limit of 1.5×. Taking Ha at "),
        "{choice}"
    );
    // With Ha done, only what the Moon rules out is left.
    let waiting = b
        .until(|r| matches!(r.stage, PlanStage::Waiting { .. }))
        .await;
    assert!(
        matches!(&waiting.stage, PlanStage::Waiting { reason, .. }
            if reason.starts_with("Moonlight costs ") && reason.ends_with("over its limit of 1.5×")),
        "{waiting:?}"
    );
    assert!(b.mount().parked);
    let taken = frames(&b);
    let first = taken.iter().position(|goal| goal == "ha").unwrap();
    assert_eq!(taken[first..], ["ha", "ha"], "{taken:?}");
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
}
