//! What moonlight costs the plan's filters, as a person reads it.
//!
//! The planner decides by moonlight on its own. This only explains what it
//! chose, and why something else waits.

use psf_guard_director_core::geometry::MoonlightCost;

fn times(factor: f64) -> String {
    match factor < 10.0 {
        true => format!("{factor:.1}×"),
        false => format!("{factor:.0}×"),
    }
}

/// Why the filter that suffers most from moonlight waits, and what is taken
/// of `goal` instead. None if moonlight sets no filter behind that one.
pub(crate) fn reason(
    costs: &[MoonlightCost],
    goal: Option<&str>,
    filter_of: impl Fn(&str) -> String,
) -> Option<String> {
    let filter = goal.map(&filter_of);
    let taken = costs.iter().find(|c| Some(c.goal_id.as_str()) == goal);
    let over = |c: &MoonlightCost| c.limit.is_some_and(|limit| c.penalty > limit);
    let waits = costs
        .iter()
        .filter(|c| Some(filter_of(&c.goal_id)) != filter)
        .filter(|c| taken.map_or_else(|| over(c), |taken| c.penalty > taken.penalty))
        .max_by(|a, b| a.penalty.total_cmp(&b.penalty))?;
    let mut text = format!(
        "Moonlight costs {} for {} now",
        times(waits.penalty),
        filter_of(&waits.goal_id)
    );
    if let Some(limit) = waits.limit.filter(|_| over(waits)) {
        text += &format!(", over its limit of {}", times(limit));
    }
    if let Some(filter) = filter {
        text += &format!(". Taking {filter}");
        if let Some(taken) = taken {
            text += &format!(" at {}", times(taken.penalty));
        }
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_what_waits_and_what_is_taken_instead() {
        let cost = |goal_id: &str, penalty, limit| MoonlightCost {
            goal_id: goal_id.into(),
            penalty,
            limit,
        };
        let costs = [cost("oiii", 5.13, Some(3.0)), cost("ha", 2.79, None)];
        let said = |goal| reason(&costs, goal, |goal| goal.to_uppercase());
        for (goal, text) in [
            (
                Some("ha"),
                "Moonlight costs 5.1× for OIII now, over its limit of 3.0×. Taking HA at 2.8×",
            ),
            (
                Some("l"),
                "Moonlight costs 5.1× for OIII now, over its limit of 3.0×. Taking L",
            ),
            (
                None,
                "Moonlight costs 5.1× for OIII now, over its limit of 3.0×",
            ),
        ] {
            assert_eq!(said(goal).as_deref(), Some(text));
        }
        assert_eq!(said(Some("oiii")), None);
        // a dark sky, and a filter the Moon does not rule out
        let dark = [cost("oiii", 1.0, Some(3.0)), cost("ha", 1.0, None)];
        assert_eq!(reason(&dark, Some("ha"), str::to_owned), None);
        assert_eq!(reason(&dark, None, str::to_owned), None);
    }
}
