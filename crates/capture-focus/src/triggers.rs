//! When autofocus starts by itself: what changed since a camera's last
//! run, against what its settings allow.
//!
//! No clock and no device: whoever asks says what is so now.
//!
//! A run that failed or was cancelled counts too. If only the good ones
//! did, a cloud would start a run before every light until it was gone. But
//! one that left the focuser partway along its sweep does not: focus is off
//! then, and the next light needs it.

use capture_types::{AutofocusReason, AutofocusTriggers, FrameAnalysis};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// How many lights a star size comes from. The median of three does not
/// follow one bad frame.
const LIGHTS: usize = 3;
/// The fewest stars a light's size may come from. Fewer say more about
/// themselves than about focus.
pub(super) const FEWEST_STARS: u32 = 5;

/// What the triggers look at.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Conditions {
    pub at_ms: u64,
    /// None if it is not known, or there is no filter wheel.
    pub filter: Option<String>,
    pub temperature_c: Option<f64>,
}

/// Lights that can be compared: the filter and the exposure, in
/// milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Kind(Option<String>, u64);

/// The sizes of one kind of light's stars since the last run.
#[derive(Debug, Default)]
struct Sizes {
    first: Vec<f64>,
    last: VecDeque<f64>,
}

impl Sizes {
    fn add(&mut self, hfr: f64) {
        if self.first.len() < LIGHTS {
            self.first.push(hfr);
        }
        if self.last.len() == LIGHTS {
            self.last.pop_front();
        }
        self.last.push_back(hfr);
    }

    /// The first and the last size, once there are enough lights.
    fn change(&self) -> Option<(f64, f64)> {
        let median = |mut sizes: Vec<f64>| {
            sizes.sort_by(f64::total_cmp);
            sizes[LIGHTS / 2]
        };
        (self.first.len() == LIGHTS).then(|| {
            let last = self.last.iter().copied().collect();
            (median(self.first.clone()), median(last))
        })
    }
}

/// One camera's focus since its last run.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    pub(super) thermal: Option<super::thermal::Anchor>,
    pub(super) quality: super::quality::Quality,
    /// As the last run began, but for the time, which is when it ended.
    last: Option<Conditions>,
    /// The lights that have not been measured yet, by sequence.
    taken: BTreeMap<u64, Kind>,
    sizes: HashMap<Kind, Sizes>,
}

impl Watch {
    /// A run has ended. `None` if it left the camera out of focus.
    pub fn ran(&mut self, conditions: Option<Conditions>) {
        *self = Self {
            last: conditions,
            ..Self::default()
        };
    }

    /// A light was taken. Its measurements come later, or never.
    pub fn took(&mut self, sequence: u64, filter: Option<String>, seconds: f64) {
        let kind = Kind(filter, (1000.0 * seconds).round() as u64);
        self.taken.insert(sequence, kind);
    }

    pub fn measured(&mut self, analysis: &FrameAnalysis) {
        self.quality.measured(analysis);
        let (FrameAnalysis::Done { sequence, .. } | FrameAnalysis::Failed { sequence, .. }) =
            analysis;
        let kind = self.taken.remove(sequence);
        // frames are measured in order, so the ones before it were left out
        self.taken = self.taken.split_off(sequence);
        if let (Some(kind), FrameAnalysis::Done { stats, .. }) = (kind, analysis)
            && let Some(hfr) = stats.hfr.filter(|hfr| hfr.stars >= FEWEST_STARS)
        {
            self.sizes.entry(kind).or_default().add(hfr.median);
        }
    }

    /// Why a run is due, if it is.
    pub fn due(&self, on: &AutofocusTriggers, now: &Conditions) -> Option<AutofocusReason> {
        if !on.any() {
            return None;
        }
        let Some(last) = &self.last else {
            return Some(AutofocusReason::NoRun {});
        };
        if on.filter
            && let Some(to) = &now.filter
            && last.filter.as_ref() != Some(to)
        {
            return Some(AutofocusReason::Filter {
                from: last.filter.clone(),
                to: to.clone(),
            });
        }
        if let (Some(most), Some(from), Some(to)) =
            (on.degrees, last.temperature_c, now.temperature_c)
            && (to - from).abs() >= most
        {
            return Some(AutofocusReason::Temperature { from, to });
        }
        if let Some(percent) = on.hfr_percent {
            let grown = self.sizes.values().filter_map(Sizes::change);
            let worst = grown.max_by(|a, b| (a.1 / a.0).total_cmp(&(b.1 / b.0)));
            if let Some((from, to)) = worst
                && to >= from * (1.0 + percent / 100.0)
            {
                return Some(AutofocusReason::Hfr { from, to });
            }
        }
        let minutes = now.at_ms.saturating_sub(last.at_ms) / 60_000;
        if on.minutes.is_some_and(|most| minutes >= u64::from(most)) {
            return Some(AutofocusReason::Time {
                minutes: u32::try_from(minutes).unwrap_or(u32::MAX),
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::{AutofocusRequest, DeviceId, FrameHfr, FrameStats};

    fn off() -> AutofocusTriggers {
        AutofocusTriggers {
            request: AutofocusRequest {
                camera: DeviceId::new("camera"),
                seconds: 2.0,
                step: 100,
                side: 4,
                save: true,
            },
            filter: false,
            degrees: None,
            minutes: None,
            hfr_percent: None,
            thermal: None,
            hfr_limit_px: None,
        }
    }

    fn at(minutes: u64, filter: &str, temperature_c: f64) -> Conditions {
        Conditions {
            at_ms: 1_700_000_000_000 + 60_000 * minutes,
            filter: Some(filter.into()),
            temperature_c: Some(temperature_c),
        }
    }

    fn after_a_run() -> Watch {
        let mut watch = Watch::default();
        watch.ran(Some(at(0, "L", 10.0)));
        watch
    }

    fn done(sequence: u64, median: f64, stars: u32) -> FrameAnalysis {
        FrameAnalysis::Done {
            sequence,
            stats: FrameStats {
                hfr: Some(FrameHfr {
                    median,
                    spread: 0.1,
                    stars,
                }),
                ..FrameStats::default()
            },
        }
    }

    /// Takes and measures lights of these sizes.
    fn lights(watch: &mut Watch, from: u64, filter: &str, seconds: f64, sizes: &[f64]) {
        for (sequence, size) in (from..).zip(sizes) {
            watch.took(sequence, Some(filter.into()), seconds);
            watch.measured(&done(sequence, *size, 50));
        }
    }

    #[test]
    fn each_trigger_looks_at_its_own_change() {
        let watch = after_a_run();
        let filter = AutofocusTriggers {
            filter: true,
            ..off()
        };
        let degrees = AutofocusTriggers {
            degrees: Some(2.0),
            ..off()
        };
        let minutes = AutofocusTriggers {
            minutes: Some(30),
            ..off()
        };
        assert_eq!(watch.due(&filter, &at(500, "L", 0.0)), None);
        assert_eq!(
            watch.due(&filter, &at(0, "Ha", 10.0)),
            Some(AutofocusReason::Filter {
                from: Some("L".into()),
                to: "Ha".into()
            })
        );
        assert_eq!(watch.due(&degrees, &at(500, "Ha", 8.1)), None);
        for to in [8.0, 12.5] {
            assert_eq!(
                watch.due(&degrees, &at(0, "L", to)),
                Some(AutofocusReason::Temperature { from: 10.0, to })
            );
        }
        assert_eq!(watch.due(&minutes, &at(29, "Ha", 0.0)), None);
        assert_eq!(
            watch.due(&minutes, &at(31, "L", 10.0)),
            Some(AutofocusReason::Time { minutes: 31 })
        );
        assert_eq!(watch.due(&off(), &at(500, "Ha", 0.0)), None);
    }

    #[test]
    fn what_is_not_known_starts_nothing_but_a_first_run() {
        let filter = AutofocusTriggers {
            filter: true,
            degrees: Some(1.0),
            ..off()
        };
        let watch = Watch::default();
        assert_eq!(watch.due(&off(), &at(0, "L", 0.0)), None);
        assert_eq!(
            watch.due(&filter, &at(0, "L", 0.0)),
            Some(AutofocusReason::NoRun {})
        );
        // a wheel between slots, a focuser without a thermometer, and a
        // clock set back
        let nothing = Conditions {
            at_ms: 0,
            ..Conditions::default()
        };
        let all = AutofocusTriggers {
            minutes: Some(1),
            hfr_percent: Some(10.0),
            ..filter
        };
        assert_eq!(after_a_run().due(&all, &nothing), None);
    }

    #[test]
    fn stars_must_stay_large_to_start_a_run() {
        let on = AutofocusTriggers {
            hfr_percent: Some(15.0),
            ..off()
        };
        let now = at(1, "L", 10.0);
        let mut watch = after_a_run();
        lights(&mut watch, 1, "L", 60.0, &[2.0, 2.1, 1.9, 2.1, 2.0]);
        // one bad frame
        lights(&mut watch, 6, "L", 60.0, &[4.0]);
        assert_eq!(watch.due(&on, &now), None);
        // another kind of light is not compared with them
        lights(&mut watch, 7, "Ha", 60.0, &[2.6, 2.6]);
        lights(&mut watch, 9, "L", 300.0, &[2.6, 2.6]);
        assert_eq!(watch.due(&on, &now), None);
        lights(&mut watch, 11, "L", 60.0, &[2.4]);
        assert_eq!(
            watch.due(&on, &now),
            Some(AutofocusReason::Hfr { from: 2.0, to: 2.4 })
        );
        // the next run starts it over
        watch.ran(Some(now.clone()));
        assert_eq!(watch.due(&on, &now), None);
        watch.ran(None);
        assert_eq!(watch.due(&on, &now), Some(AutofocusReason::NoRun {}));
    }

    #[test]
    fn only_lights_since_the_run_with_enough_stars_count() {
        let mut watch = after_a_run();
        // too few stars, never measured, failed, and not a light at all
        for sequence in 1..=3 {
            watch.took(sequence, None, 60.0);
        }
        watch.measured(&done(1, 9.0, FEWEST_STARS - 1));
        watch.measured(&FrameAnalysis::Failed {
            sequence: 3,
            reason: "no".into(),
        });
        watch.measured(&done(4, 9.0, 50));
        assert!(watch.taken.is_empty(), "{watch:?}");
        assert!(watch.sizes.is_empty(), "{watch:?}");
        // taken before a run and measured after it
        watch.took(5, None, 60.0);
        watch.ran(Some(at(1, "L", 10.0)));
        watch.measured(&done(5, 9.0, 50));
        assert!(watch.sizes.is_empty(), "{watch:?}");
    }
}
