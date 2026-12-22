// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
//
// Ported from the Hocus Focus plugin for N.I.N.A.,
// Copyright © 2021 - 2026 George Hilios.

//! Where an autofocus sweep goes next.
//!
//! The sweep does not know where focus is. It starts a few steps behind
//! where the focuser is and walks ahead, which is the way every move ends,
//! so few moves have to take up backlash. It goes on until the curve has a
//! low point with an arm on each side, then measures what is missing of the
//! shorter arm. If it gets nowhere, it turns around, once.
//!
//! Hocus Focus's rules, with three differences: its sweep always walks
//! inward; it does not give up when the second way leads nowhere either; and
//! it stops with an error at the end of travel, where this uses what is
//! there.

use crate::{Point, Trends, trends};
use std::ops::RangeInclusive;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkConfig {
    /// Where the focuser is, the best guess of focus.
    pub start: i32,
    /// Steps between points, more than 0.
    pub step: i32,
    /// How many points each arm of the curve needs.
    pub side: usize,
    /// The way every move ends: 1 for higher positions, -1 for lower.
    pub ahead: i32,
    /// Where the focuser can go.
    pub travel: RangeInclusive<i32>,
    /// How many steps may go by one way without a smaller star.
    pub patience: usize,
}

/// Why a sweep ended without a curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GiveUp {
    /// Too many frames had no stars, both ways.
    NoStars,
    /// The stars got no smaller, both ways.
    NoMinimum,
    /// The focuser cannot go on, and focus is not between its points.
    EndOfTravel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Measure these positions, in this order, then ask again.
    Measure(Vec<i32>),
    /// Both arms are there.
    Done,
    GiveUp(GiveUp),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Behind,
    Ahead,
}

impl Way {
    fn other(self) -> Self {
        match self {
            Self::Behind => Self::Ahead,
            Self::Ahead => Self::Behind,
        }
    }
}

/// A sweep in progress. Its places count steps ahead of the start.
#[derive(Debug, Clone)]
pub struct Walk {
    config: WalkConfig,
    /// The places it may go.
    open: RangeInclusive<i32>,
    /// The places it has been.
    been: RangeInclusive<i32>,
    points: Vec<Point>,
    failed: Vec<i32>,
    begun: bool,
    filled: bool,
    way: Way,
    /// Set once it has turned around.
    turned: Option<Way>,
    /// Steps each way since the stars last got smaller.
    idle: [usize; 2],
    smallest: f64,
    /// The failures from before it turned around.
    forgiven: usize,
}

impl Walk {
    pub fn new(config: WalkConfig) -> Self {
        let (low, high) = (*config.travel.start(), *config.travel.end());
        // towards zero, so both ends are inside
        let toward = |end: i32| (end - config.start) * config.ahead / config.step;
        let (a, b) = (toward(low), toward(high));
        Self {
            open: a.min(b)..=a.max(b),
            been: RangeInclusive::new(0, -1),
            config,
            points: Vec::new(),
            failed: Vec::new(),
            begun: false,
            filled: false,
            way: Way::Behind,
            turned: None,
            idle: [0; 2],
            smallest: f64::INFINITY,
            forgiven: 0,
        }
    }

    fn position(&self, place: i32) -> i32 {
        self.config.start + self.config.ahead * place * self.config.step
    }

    fn place(&self, position: i32) -> i32 {
        let steps = f64::from((position - self.config.start) * self.config.ahead);
        (steps / f64::from(self.config.step)).round() as i32
    }

    /// Adds what was measured at a position the focuser reported. None if
    /// the frame had no stars to go by.
    pub fn record(&mut self, position: i32, hfr: Option<f64>) {
        match hfr {
            Some(hfr) => self.points.push(Point {
                position: f64::from(position),
                hfr,
                spread: 0.0,
            }),
            None => self.failed.push(self.place(position)),
        }
    }

    /// Says that the focuser could not go to a position it was asked for,
    /// so nothing past it is asked for again.
    pub fn blocked(&mut self, position: i32) {
        let place = self.place(position);
        self.open = match self.way {
            Way::Behind => place + 1..=*self.open.end(),
            Way::Ahead => *self.open.start()..=place - 1,
        };
    }

    fn measure(&mut self, way: Way, places: RangeInclusive<i32>) -> Next {
        self.way = way;
        self.been = *places.start().min(self.been.start())..=*places.end().max(self.been.end());
        // always walking ahead, so only the first has backlash to take up
        Next::Measure(places.map(|place| self.position(place)).collect())
    }

    /// The next place one way, if the focuser can go there.
    fn beyond(&self, way: Way) -> Option<i32> {
        let place = match way {
            Way::Behind => self.been.start() - 1,
            Way::Ahead => self.been.end() + 1,
        };
        self.open.contains(&place).then_some(place)
    }

    fn turn(&mut self, to: Way) {
        self.turned = Some(to);
        self.idle = [0; 2];
        self.forgiven = self.failed.len();
    }

    /// What to do now, once everything asked for has been recorded.
    pub fn advance(&mut self) -> Next {
        if !self.begun {
            self.begun = true;
            let side = i32::try_from(self.config.side).unwrap_or(i32::MAX);
            let first = (-side).max(*self.open.start());
            if first < 0 {
                return self.measure(Way::Behind, first..=-1);
            }
        }
        if self.filled {
            return Next::Done;
        }
        let side = self.config.side;
        let seen = trends(&self.points);
        let (behind, ahead) = match seen {
            Some(Trends { below, above, .. }) if self.config.ahead > 0 => (below, above),
            Some(Trends { below, above, .. }) => (above, below),
            None => (0, 0),
        };
        let bracketed = behind > 0 && ahead > 0;
        if let Some(seen) = seen
            && bracketed
            && behind.max(ahead) >= side
        {
            self.filled = true;
            return self.fill(self.place(seen.lowest.position as i32), ahead);
        }

        let smallest = seen.map_or(f64::INFINITY, |t| t.lowest.hfr);
        if smallest < self.smallest - 1e-6 {
            self.smallest = smallest;
            self.idle = [0; 2];
        }
        if self.failed.len() - self.forgiven >= side {
            match self.turned {
                None => self.turn(self.way.other()),
                Some(_) => return Next::GiveUp(GiveUp::NoStars),
            }
        }
        let natural = if ahead < side {
            Way::Ahead
        } else {
            Way::Behind
        };
        let mut way = self.turned.unwrap_or(natural);
        if !bracketed && self.idle[way as usize] >= self.config.patience.max(side + 1) {
            match self.turned {
                None => {
                    way = way.other();
                    self.turn(way);
                }
                Some(_) => return Next::GiveUp(GiveUp::NoMinimum),
            }
        }
        let full = side
            <= match way {
                Way::Behind => ahead,
                Way::Ahead => behind,
            };
        let place = match self.beyond(way) {
            Some(place) => place,
            // use the arm that can still grow, if focus is already between
            None if bracketed => match self.beyond(way.other()).filter(|_| !full) {
                Some(place) => {
                    way = way.other();
                    place
                }
                None => return Next::Done,
            },
            // or the stars shrink all the way to the end, so focus is past it
            None if self.turned.is_some() || full => {
                return Next::GiveUp(GiveUp::EndOfTravel);
            }
            None => {
                way = way.other();
                self.turn(way);
                match self.beyond(way) {
                    Some(place) => place,
                    None => return Next::GiveUp(GiveUp::EndOfTravel),
                }
            }
        };
        self.idle[way as usize] += 1;
        self.measure(way, place..=place)
    }

    /// Measures what the shorter arm lacks. Places without stars do not
    /// count towards it.
    fn fill(&mut self, lowest: i32, ahead: usize) -> Next {
        let side = self.config.side;
        let without = |on: &dyn Fn(i32) -> bool| self.failed.iter().filter(|&&f| on(f)).count();
        let (way, places) = if ahead >= side {
            let reach = (side + without(&|f| f < lowest)) as i32;
            let first = (lowest - reach).max(*self.open.start());
            (Way::Behind, first..=self.been.start() - 1)
        } else {
            let reach = (side + without(&|f| f > lowest)) as i32;
            let last = (lowest + reach).min(*self.open.end());
            (Way::Ahead, self.been.end() + 1..=last)
        };
        if places.is_empty() {
            return Next::Done;
        }
        self.measure(way, places)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(start: i32, ahead: i32) -> WalkConfig {
        WalkConfig {
            start,
            step: 100,
            side: 4,
            ahead,
            travel: 0..=50_000,
            patience: 8,
        }
    }

    /// Runs a walk over stars of size `hfr`, and returns where it went.
    fn run(config: WalkConfig, hfr: impl Fn(i32) -> Option<f64>) -> (Vec<i32>, Next) {
        let mut walk = Walk::new(config);
        let mut went = Vec::new();
        loop {
            match walk.advance() {
                Next::Measure(positions) => {
                    assert!(!positions.is_empty());
                    for position in positions {
                        walk.record(position, hfr(position));
                        went.push(position);
                    }
                }
                end => return (went, end),
            }
            assert!(went.len() < 200, "endless: {went:?}");
        }
    }

    /// Stars that are smallest at `best`, and lost past `lost` steps away.
    fn stars(best: i32, lost: i32) -> impl Fn(i32) -> Option<f64> {
        move |position| {
            let away = f64::from(position - best);
            ((position - best).abs() <= lost).then(|| 2.0 * (1.0 + (away / 150.0).powi(2)).sqrt())
        }
    }

    fn arms(went: &[i32], best: i32) -> (usize, usize) {
        let below = went.iter().filter(|&&p| p < best).count();
        (below, went.len() - below)
    }

    #[test]
    fn near_focus_it_walks_straight_through() {
        let (went, end) = run(config(20_000, 1), stars(20_010, 5_000));
        assert_eq!(end, Next::Done);
        let expected: Vec<i32> = (-4..=4).map(|i| 20_000 + 100 * i).collect();
        assert_eq!(went, expected, "nine points, each move the same way");
        // and the other way round
        let (went, end) = run(config(20_000, -1), stars(20_010, 5_000));
        assert_eq!(end, Next::Done);
        assert!(went.is_sorted_by(|a, b| a > b), "{went:?}");
        assert_eq!(went.len(), 9);
    }

    #[test]
    fn it_finds_focus_ahead_and_behind() {
        for ahead in [1, -1] {
            for best in [18_500, 19_400, 19_800, 20_300, 20_900, 22_100] {
                let (went, end) = run(config(20_000, ahead), stars(best, 5_000));
                assert_eq!(end, Next::Done, "{best}");
                let (below, above) = arms(&went, best);
                assert!(below >= 4 && above >= 4, "{best}: {went:?}");
                let mut once = went.clone();
                once.sort_unstable();
                once.dedup();
                assert_eq!(once.len(), went.len(), "each place once: {went:?}");
            }
        }
    }

    #[test]
    fn a_long_way_down_is_not_turned_back() {
        let (went, end) = run(config(20_000, 1), stars(23_000, 9_000));
        assert_eq!(end, Next::Done);
        assert!(went.is_sorted(), "{went:?}");
    }

    #[test]
    fn frames_without_stars_turn_it_around_once() {
        // focus ahead, and no stars behind the start
        let (went, end) = run(config(20_000, 1), stars(20_600, 650));
        assert_eq!(end, Next::Done, "{went:?}");
        assert!(arms(&went, 20_600).1 >= 4, "{went:?}");

        let (went, end) = run(config(20_000, 1), |_| None);
        assert_eq!(end, Next::GiveUp(GiveUp::NoStars));
        assert_eq!(went.len(), 8, "four each way: {went:?}");
    }

    #[test]
    fn stars_that_never_change_end_it() {
        let (went, end) = run(config(20_000, 1), |_| Some(3.0));
        assert_eq!(end, Next::GiveUp(GiveUp::NoMinimum));
        assert!(went.len() < 30, "{went:?}");
    }

    #[test]
    fn it_makes_do_at_the_end_of_travel() {
        // two points below focus are all there is room for
        let mut near = config(500, 1);
        near.travel = 300..=50_000;
        let (went, end) = run(near, stars(520, 5_000));
        assert_eq!(end, Next::Done);
        assert_eq!(went, [300, 400, 500, 600, 700, 800, 900]);

        // focus is past the end
        let mut past = config(500, 1);
        past.travel = 300..=2_000;
        let (went, end) = run(past, stars(-900, 5_000));
        assert_eq!(end, Next::GiveUp(GiveUp::EndOfTravel), "{went:?}");
        assert_eq!(went, [300, 400, 500, 600, 700], "no further than it must");
    }

    #[test]
    fn a_position_it_could_not_reach_is_not_asked_for_again() {
        let mut walk = Walk::new(config(20_000, 1));
        let mut asked = Vec::new();
        while let Next::Measure(positions) = walk.advance() {
            for position in positions {
                asked.push(position);
                if position < 19_800 {
                    walk.blocked(position);
                } else {
                    walk.record(position, stars(20_000, 5_000)(position));
                }
            }
        }
        let blocked: Vec<_> = asked.iter().filter(|&&p| p < 19_800).collect();
        assert_eq!(blocked.len(), 2, "only the ones first asked for: {asked:?}");
        assert!(asked.contains(&20_400));
    }
}
