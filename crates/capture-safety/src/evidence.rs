//! How far one source is believed.
//!
//! The rules are Field Kit's, the N.I.N.A. plugin: that it is safe is
//! evidence with an age, a source that cannot be reached is not one that
//! says it is unsafe, and getting back to safe takes longer than leaving it.
//!
//! There is no clock here. Times are from any fixed moment on, and must not
//! go back.

use crate::alpaca::Answer;
use capture_types::{SafetyPhase, SafetyReading, SafetyTiming};
use std::time::Duration;

fn seconds(seconds: f64) -> Duration {
    // the settings have been checked
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}

/// What is known of a source.
#[derive(Debug, Clone)]
pub(crate) struct Evidence {
    timing: SafetyTiming,
    pub(crate) phase: SafetyPhase,
    /// Whether it lets the rig take frames.
    pub(crate) permits: bool,
    pub(crate) reason: String,
    pub(crate) reading: Option<SafetyReading>,
    pub(crate) failed_checks: u32,
    pub(crate) unsafe_readings: u32,
    pub(crate) safe_readings: u32,
    /// Expiry of the last safe reading, including the sensor's own age.
    expires: Option<Duration>,
    /// When the first of the safe readings in a row arrived.
    run_from: Option<Duration>,
}

impl Evidence {
    pub(crate) fn new(timing: SafetyTiming) -> Self {
        Self {
            timing,
            phase: SafetyPhase::Unknown,
            permits: false,
            reason: "It has not answered yet".into(),
            reading: None,
            failed_checks: 0,
            unsafe_readings: 0,
            safe_readings: 0,
            expires: None,
            run_from: None,
        }
    }

    fn begin_again(&mut self) {
        (self.safe_readings, self.run_from) = (0, None);
    }

    fn withdraw(&mut self, phase: SafetyPhase, reason: String) {
        self.permits = false;
        self.begin_again();
        (self.phase, self.reason) = (phase, reason);
    }

    /// Lets go of a safe reading that is too old. To be called often, since
    /// that happens while nothing answers.
    pub(crate) fn expire(&mut self, now: Duration) {
        let old = self.expires.is_some_and(|until| now >= until);
        if old && !self.phase.confirmed() {
            let seconds = self.timing.max_age_seconds;
            let why = format!("It last said it is safe more than {seconds} s ago");
            self.withdraw(SafetyPhase::Stale, why);
        }
    }

    /// One request failed, which may be sent again.
    pub(crate) fn attempt_failed(&mut self, now: Duration, why: &str) {
        self.expire(now);
        self.begin_again();
        if self.permits {
            self.phase = match self.unsafe_readings {
                0 => SafetyPhase::Grace,
                _ => SafetyPhase::Doubtful,
            };
        } else if self.phase == SafetyPhase::Confirming {
            self.phase = SafetyPhase::Unknown;
        }
        self.reason = match self.phase {
            // what it said still stands
            SafetyPhase::Unsafe if self.unsafe_readings > 0 => {
                format!("It said it is not safe, and then: {why}")
            }
            _ => why.to_owned(),
        };
    }

    /// A check ended. `asked` is when its last request was sent.
    pub(crate) fn checked(&mut self, answer: &Answer, asked: Duration, now: Duration) {
        // a late answer does not make up for the time it took
        self.expire(now);
        let reading = match answer {
            Answer::Fault(why) => return self.withdraw(SafetyPhase::Faulted, why.clone()),
            Answer::Failed { why, .. } => {
                self.attempt_failed(now, why);
                self.failed_checks = self.failed_checks.saturating_add(1);
                if self.failed_checks >= self.timing.failed_checks {
                    let why = format!("{} checks in a row failed: {why}", self.failed_checks);
                    self.withdraw(SafetyPhase::Unsafe, why);
                }
                return;
            }
            Answer::Reading(reading) => *reading,
        };
        self.failed_checks = 0;
        self.reading = Some(reading);
        if let Some(sample) = reading.sample
            && sample.age_seconds >= self.timing.max_age_seconds
        {
            return self.withdraw(
                SafetyPhase::Stale,
                format!(
                    "Observation {:.1} s old. Limit {} s",
                    sample.age_seconds, self.timing.max_age_seconds
                ),
            );
        }
        match reading.safe {
            true => self.says_safe(reading, asked, now),
            false => self.says_unsafe(reading),
        }
        self.expire(now);
    }

    fn says_unsafe(&mut self, reading: SafetyReading) {
        self.begin_again();
        self.unsafe_readings = self.unsafe_readings.saturating_add(1);
        let said = said(reading);
        if self.unsafe_readings >= self.timing.unsafe_readings {
            return self.withdraw(SafetyPhase::Unsafe, said);
        }
        let of = self.timing.unsafe_readings;
        (self.phase, self.reason) = (
            SafetyPhase::Doubtful,
            format!("{said}, {} times of {of}", self.unsafe_readings),
        );
    }

    fn says_safe(&mut self, reading: SafetyReading, asked: Duration, now: Duration) {
        self.unsafe_readings = 0;
        if now.saturating_sub(asked) >= seconds(self.timing.max_age_seconds) {
            let why = "Its answer was too old when it came".into();
            return self.withdraw(SafetyPhase::Stale, why);
        }
        let (base, age) = reading
            .sample
            .map_or((asked, Duration::ZERO), |s| (now, seconds(s.age_seconds)));
        self.expires =
            Some(base.saturating_add(seconds(self.timing.max_age_seconds).saturating_sub(age)));
        // from its arrival on, as nothing was known before
        let run_from = *self.run_from.get_or_insert(now);
        self.safe_readings = self.safe_readings.saturating_add(1);
        let (wanted, hold) = (self.timing.safe_readings, self.timing.hold_seconds);
        if self.safe_readings >= wanted && now.saturating_sub(run_from) >= seconds(hold) {
            self.permits = true;
        }
        (self.phase, self.reason) = match self.permits {
            true => (SafetyPhase::Safe, said(reading)),
            false => (
                SafetyPhase::Confirming,
                format!(
                    "{}, but has to say so {wanted} times and for {hold} s",
                    said(reading)
                ),
            ),
        };
    }
}

fn said(reading: SafetyReading) -> String {
    if let Some(sample) = reading.sample {
        let bound = if sample.limit.metric.minimum() {
            "min"
        } else {
            "max"
        };
        let unit = sample.limit.metric.unit();
        return format!(
            "{:.3} {unit} · {bound} {} {unit}",
            sample.value, sample.limit.threshold
        );
    }
    use capture_types::RoofState::*;
    match (reading.roof, reading.safe) {
        (None, true) => "It says it is safe",
        (None, false) => "It says it is not safe",
        (Some(Open), _) => "It is open",
        (Some(Closed), _) => "It is closed",
        (Some(Opening), _) => "It is opening",
        (Some(Closing), _) => "It is closing",
        (Some(Error), _) => "It does not know whether it is open",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use SafetyPhase::*;

    #[test]
    fn a_recent_poll_cannot_refresh_an_old_sample() {
        let mut e = Evidence::new(SafetyTiming {
            safe_readings: 1,
            hold_seconds: 0.,
            max_age_seconds: 30.,
            ..Default::default()
        });
        let limit = capture_types::SafetyLimit {
            metric: capture_types::SafetyMetric::Humidity,
            threshold: 90.,
        };
        let start = Duration::from_secs(2);
        e.checked(
            &Answer::Reading(crate::limits::reading(limit, 30., 28., 30.)),
            start,
            start,
        );
        assert!(e.permits);
        e.expire(start + Duration::from_secs(2));
        assert_eq!(e.phase, Stale);
        assert!(!e.permits);
    }

    /// A source whose requests take no time.
    struct Bench(Evidence);

    impl Bench {
        fn new(change: impl FnOnce(&mut SafetyTiming)) -> Self {
            let mut timing = SafetyTiming::default();
            change(&mut timing);
            Self(Evidence::new(timing))
        }

        fn at(&mut self, now: u64, answer: &Answer) -> (SafetyPhase, bool) {
            let now = Duration::from_secs(now);
            self.0.checked(answer, now, now);
            (self.0.phase, self.0.permits)
        }

        fn says(&mut self, now: u64, safe: bool) -> (SafetyPhase, bool) {
            let roof = None;
            self.at(
                now,
                &Answer::Reading(SafetyReading {
                    safe,
                    roof,
                    sample: None,
                }),
            )
        }

        fn fails(&mut self, now: u64) -> (SafetyPhase, bool) {
            let (why, after) = ("No answer".into(), None);
            self.at(now, &Answer::Failed { why, after })
        }

        fn look(&mut self, now: u64) -> (SafetyPhase, bool) {
            self.0.expire(Duration::from_secs(now));
            (self.0.phase, self.0.permits)
        }

        /// Safe, with its last reading at 60 s.
        fn safe(change: impl FnOnce(&mut SafetyTiming)) -> Self {
            let mut bench = Self::new(change);
            assert_eq!(bench.says(0, true), (Confirming, false));
            assert_eq!(bench.says(30, true), (Confirming, false));
            assert_eq!(bench.says(60, true), (Safe, true));
            bench
        }
    }

    #[test]
    fn two_missed_checks_are_borne_and_the_third_is_not() {
        let mut s = Bench::safe(|t| t.max_age_seconds = 600.0);
        assert_eq!(s.fails(90), (Grace, true));
        assert_eq!(s.fails(120), (Grace, true));
        assert_eq!(s.fails(150), (Unsafe, false));
        assert!(s.0.reason.contains("3 checks"), "{}", s.0.reason);
    }

    #[test]
    fn a_safe_reading_holds_exactly_for_its_age() {
        let mut s = Bench::safe(|_| {});
        s.fails(90);
        assert_eq!(s.look(149), (Grace, true));
        assert_eq!(s.look(150), (Stale, false));
        // and a failure afterwards does not make it better
        assert!(!s.fails(151).1);
    }

    #[test]
    fn failures_never_make_it_safe() {
        let mut s = Bench::new(|_| {});
        assert_eq!(s.look(1000), (Unknown, false));
        assert_eq!(s.fails(1001), (Unknown, false));
        assert_eq!(s.says(1002, true), (Confirming, false));
        assert_eq!(s.fails(1003), (Unknown, false));
    }

    #[test]
    fn unsafe_is_at_once_unless_it_is_to_be_said_more_often() {
        let mut s = Bench::safe(|_| {});
        assert_eq!(s.says(61, false), (Unsafe, false));
        // which a failure afterwards does not hide
        s.fails(62);
        assert!(s.0.reason.contains("not safe"), "{}", s.0.reason);

        let mut s = Bench::safe(|t| t.unsafe_readings = 3);
        assert_eq!(s.says(62, false), (Doubtful, true));
        assert_eq!(s.says(64, false), (Doubtful, true));
        // a failure in between is no unsafe reading, and takes none back
        assert_eq!(s.fails(65), (Doubtful, true));
        assert_eq!(s.says(66, false), (Unsafe, false));
        // a safe one does
        let mut s = Bench::safe(|t| t.unsafe_readings = 2);
        s.says(62, false);
        assert_eq!(s.says(64, true), (Safe, true));
        assert_eq!(s.says(66, false), (Doubtful, true));
        // and doubt does not keep the last safe one fresh
        assert_eq!(s.look(154), (Stale, false));
    }

    #[test]
    fn being_safe_again_takes_the_readings_and_the_time() {
        let quick = |t: &mut SafetyTiming| t.poll_seconds = 1.0;
        let mut s = Bench::safe(quick);
        s.says(61, false);
        assert_eq!(s.says(62, true), (Confirming, false));
        s.says(63, true);
        // three of them, but only for two seconds
        assert_eq!(s.says(64, true), (Confirming, false));
        assert_eq!(s.look(75), (Confirming, false), "looking is no reading");
        assert_eq!(s.says(75, true), (Safe, true));

        // one failed request begins it again, even if the next one answers
        let mut s = Bench::safe(quick);
        s.says(61, false);
        s.says(62, true);
        s.says(71, true);
        s.0.attempt_failed(Duration::from_secs(72), "No answer");
        assert_eq!(s.says(73, true), (Confirming, false));
        assert_eq!(s.0.safe_readings, 1);
    }

    #[test]
    fn a_fault_counts_at_once() {
        let mut s = Bench::safe(|_| {});
        let fault = Answer::Fault("It is no Alpaca server".into());
        assert_eq!(s.at(61, &fault), (Faulted, false));
        assert_eq!(s.says(62, true), (Confirming, false));
    }

    #[test]
    fn an_answer_that_comes_late_is_worth_less() {
        let mut s = Bench::safe(|_| {});
        let at = Duration::from_secs;
        let (safe, roof) = (true, None);
        let reading = Answer::Reading(SafetyReading {
            safe,
            roof,
            sample: None,
        });
        // it took from 61 s to 152 s, and what was known has expired
        s.0.checked(&reading, at(61), at(152));
        assert_eq!((s.0.phase, s.0.permits), (Stale, false));
        // its age counts from the question
        let mut s = Bench::safe(|_| {});
        s.0.checked(&reading, at(70), at(100));
        assert_eq!(s.look(159), (Safe, true));
        assert_eq!(s.look(160), (Stale, false));
    }

    #[test]
    fn a_roof_says_how_it_stands() {
        let mut s = Bench::new(|_| {});
        let roof = |roof, safe| {
            let roof = Some(roof);
            Answer::Reading(SafetyReading {
                safe,
                roof,
                sample: None,
            })
        };
        s.at(0, &roof(capture_types::RoofState::Closing, false));
        assert_eq!((s.0.phase, &*s.0.reason), (Unsafe, "It is closing"));
    }
}
