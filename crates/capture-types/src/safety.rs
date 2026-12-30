//! What watches the weather and the roof, and what it means for the rig.

use crate::{SafetyLimit, SafetySample};
use serde::{Deserialize, Serialize};

/// What a source of safety is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SafetyKind {
    /// An Alpaca safety monitor, which says whether it is safe.
    Monitor,
    /// One numeric reading and its configured threshold.
    Limit,
    /// An Alpaca dome, which says whether its shutter is open. A roof that
    /// rolls off is one too.
    Roof,
}

/// What the rig does once a source no longer says it is safe. Each does
/// what the ones before it do, too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SafetyResponse {
    /// The frame under way ends, and none begins.
    Hold,
    /// The frame under way is given up, and guiding and tracking stop.
    Stop,
    /// The mount parks, unless the roof is in its way.
    Park,
    /// Then every roof that the daemon may close closes, too. Nothing opens
    /// it again.
    Close,
}

/// How a source is asked, and what it takes to believe it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct SafetyTiming {
    /// From one check to the next, in seconds.
    pub poll_seconds: f64,
    /// How long one request may take.
    pub timeout_seconds: f64,
    /// How often a request that fails is sent in one check.
    pub attempts: u32,
    /// So many failed checks in a row are unsafe.
    pub failed_checks: u32,
    /// So many unsafe readings in a row are unsafe.
    pub unsafe_readings: u32,
    /// So many safe readings in a row are safe again.
    pub safe_readings: u32,
    /// How long a safe reading holds, from when it was asked for.
    pub max_age_seconds: f64,
    /// How long it has to go on being safe as well.
    pub hold_seconds: f64,
}

impl Default for SafetyTiming {
    fn default() -> Self {
        Self {
            poll_seconds: 30.0,
            timeout_seconds: 1.0,
            attempts: 3,
            failed_checks: 3,
            unsafe_readings: 1,
            safe_readings: 3,
            max_age_seconds: 90.0,
            hold_seconds: 10.0,
        }
    }
}

impl SafetyTiming {
    /// What is usual for a kind of source. A roof closes within a minute, so
    /// it is looked at more often.
    pub fn usual(kind: SafetyKind) -> Self {
        match kind {
            SafetyKind::Monitor => Self::default(),
            SafetyKind::Limit => Self {
                poll_seconds: 5.,
                max_age_seconds: 30.,
                failed_checks: 1,
                unsafe_readings: 1,
                ..Self::default()
            },
            SafetyKind::Roof => Self {
                poll_seconds: 5.0,
                max_age_seconds: 30.0,
                ..Self::default()
            },
        }
    }
}

/// One device that says whether it is safe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SafetySource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub limit: Option<SafetyLimit>,
    /// What it is called. No two have the same name.
    pub name: String,
    pub kind: SafetyKind,
    /// Where its Alpaca server answers, such as http://192.168.1.30:11111.
    #[serde(default)]
    pub address: String,
    /// Its number among the server's devices of this kind, from 0.
    #[serde(default)]
    pub device: u32,
    /// One that is not is not asked, and does not count.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Asks the server to connect the device if it is not connected. Leave
    /// it off for a device that others look after. It is never disconnected.
    #[serde(default)]
    pub connect: bool,
    pub response: SafetyResponse,
    /// The telescope fits under the roof wherever it points, so the mount
    /// may move whatever the roof does. Only for a roof.
    #[serde(default)]
    pub clears: bool,
    /// The daemon may close it: when a source asks for that or a person
    /// does, at the end of a plan's night, and when the daemon dies.
    #[serde(default)]
    pub closes: bool,
    /// An operator at the rig console may request an attended opening.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub opens: bool,
    /// Permit an attended start of integrated telescope following.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub follows: bool,
    /// It is a simulator, so a simulated mount may say that nothing is in
    /// its way. Only for a roof.
    #[serde(default)]
    pub simulated: bool,
    /// The usual for its kind, if not given.
    #[serde(default)]
    pub timing: Option<SafetyTiming>,
}

fn yes() -> bool {
    true
}

impl SafetySource {
    pub fn local(&self) -> bool {
        self.limit.is_some_and(|l| l.metric.sensor().is_none())
    }
    pub fn timing(&self) -> SafetyTiming {
        self.timing
            .unwrap_or_else(|| SafetyTiming::usual(self.kind))
    }
}

/// All that watches over the rig.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct SafetySettings {
    /// Optional gradual warm-up during an operator's normal shutdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub warm_up: Option<WarmUp>,
    /// Every one that is enabled has to be safe.
    pub sources: Vec<SafetySource>,
    /// A plan goes on once it has been safe again for so many minutes.
    pub resume_minutes: f64,
}

impl Default for SafetySettings {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            warm_up: None,
            resume_minutes: 5.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct WarmUp {
    /// Raise the cooler setpoint toward this temperature before turning it off.
    pub to_c: i32,
    pub seconds: u32,
}

const MOST_SOURCES: usize = 16;
const LONGEST_NAME: usize = 100;
const LONGEST_ADDRESS: usize = 500;

impl SafetySettings {
    /// The roofs that the daemon may close.
    pub fn closable(&self) -> impl Iterator<Item = &SafetySource> {
        self.sources.iter().filter(|s| s.enabled && s.closes)
    }

    /// Whether these can be kept, or what is wrong with them. The addresses
    /// are looked at elsewhere.
    pub fn check(&self) -> Result<(), String> {
        if let Some(warm) = self.warm_up
            && (!(-100..=50).contains(&warm.to_c) || !(1..=7200).contains(&warm.seconds))
        {
            return Err("Use −100 to 50 °C and 1 to 7200 s for warm-up".into());
        }
        if self.sources.len() > MOST_SOURCES {
            return Err(format!("A rig has up to {MOST_SOURCES} safety sources"));
        }
        if !(0.0..=720.0).contains(&self.resume_minutes) {
            return Err("A plan can wait 0 to 720 minutes after it is safe again".into());
        }
        for (i, source) in self.sources.iter().enumerate() {
            let name = &source.name;
            if name.trim().is_empty() {
                return Err("Give each safety source a name".into());
            }
            if name.len() > LONGEST_NAME || name.chars().any(char::is_control) {
                return Err("That cannot be a safety source's name".into());
            }
            let same = |other: &SafetySource| other.name.eq_ignore_ascii_case(name);
            if self.sources[..i].iter().any(same) {
                return Err(format!("Two safety sources are called {name}"));
            }
            if source.address.len() > LONGEST_ADDRESS {
                return Err(format!("{name}: that cannot be an address"));
            }
            match (source.kind, source.limit) {
                (SafetyKind::Limit, Some(limit)) => {
                    if !limit.metric.valid(limit.threshold) {
                        return Err(format!(
                            "{name}: check the limit in {}",
                            limit.metric.unit()
                        ));
                    }
                    if source.local()
                        && (!source.address.is_empty() || source.connect || source.device != 0)
                    {
                        return Err(format!("{name}: local readings take no Alpaca connection"));
                    }
                }
                (SafetyKind::Limit, None) => return Err(format!("{name}: choose a limit")),
                (_, Some(_)) => {
                    return Err(format!("{name}: choose a numeric source for this limit"));
                }
                _ => {}
            }
            let roof = source.kind == SafetyKind::Roof;
            if source.follows && !roof {
                return Err(format!("{name}: only a dome can follow a telescope"));
            }
            if source.opens && !(roof && source.closes) {
                return Err(format!("{name}: allow closing this roof before opening it"));
            }
            if source.clears && !roof {
                return Err(format!("{name} is no roof that could clear the telescope"));
            }
            if (source.closes || source.simulated) && !roof {
                return Err(format!("{name} is no roof that could close"));
            }
            if source.response == SafetyResponse::Close {
                // one that is not open is on its way or out of reach, and the
                // mount cannot park under it any more
                if roof {
                    return Err(format!(
                        "{name} is a roof, and cannot close because it is not open"
                    ));
                }
                if source.enabled && self.closable().next().is_none() {
                    return Err(format!(
                        "{name} is to close the roof, but there is none that may be closed"
                    ));
                }
            }
            source
                .timing()
                .check()
                .map_err(|e| format!("{name}: {e}"))?;
        }
        Ok(())
    }
}

impl SafetyTiming {
    fn check(&self) -> Result<(), String> {
        let within = |what: &str, value: f64, least: f64, most: f64| {
            if (least..=most).contains(&value) {
                return Ok(());
            }
            Err(format!("{what} is {least} to {most} seconds"))
        };
        within(
            "The time between two checks",
            self.poll_seconds,
            0.1,
            3600.0,
        )?;
        within("The time for a request", self.timeout_seconds, 0.05, 60.0)?;
        within(
            "How long a safe reading holds",
            self.max_age_seconds,
            0.1,
            3600.0,
        )?;
        within(
            "How long it has to go on being safe",
            self.hold_seconds,
            0.0,
            3600.0,
        )?;
        if self.poll_seconds + self.timeout_seconds >= self.max_age_seconds {
            return Err(
                "A safe reading has to hold for longer than the time between two \
                        checks and one request, or it is too old before the next one"
                    .into(),
            );
        }
        if !(1..=10).contains(&self.attempts) {
            return Err("A check sends its request 1 to 10 times".into());
        }
        for count in [self.failed_checks, self.unsafe_readings, self.safe_readings] {
            if !(1..=1000).contains(&count) {
                return Err("So many in a row are 1 to 1000".into());
            }
        }
        Ok(())
    }
}

/// How a roof stands, as it says itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RoofState {
    Open,
    Closed,
    Opening,
    Closing,
    /// It does not know, or is stuck.
    Error,
}

/// What a source last said.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SafetyReading {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sample: Option<SafetySample>,
    pub safe: bool,
    /// Only from a roof. It is safe while it is open.
    pub roof: Option<RoofState>,
}

/// How far a source is believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SafetyPhase {
    /// It has not answered since the daemon, or this source, started.
    Unknown,
    /// It says it is safe, but not for long enough yet.
    Confirming,
    Safe,
    /// It does not answer, but its last safe reading still holds.
    Grace,
    /// It says it is unsafe, but not often enough yet.
    Doubtful,
    Unsafe,
    /// Its last safe reading is too old.
    Stale,
    /// It does not work as it should, which waiting does not help.
    Faulted,
}

impl SafetyPhase {
    /// Whether it is known not to be safe, rather than not known yet.
    pub fn confirmed(self) -> bool {
        matches!(self, Self::Unsafe | Self::Stale | Self::Faulted)
    }
}

/// How one source stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SafetySourceState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub network: Option<crate::NetworkLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub limit: Option<SafetyLimit>,
    pub name: String,
    pub kind: SafetyKind,
    pub response: SafetyResponse,
    pub enabled: bool,
    /// The daemon may close this roof.
    pub closes: bool,
    /// An operator at the rig console may request an attended opening.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub opens: bool,
    /// Permit an attended start of integrated telescope following.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub follows: bool,
    /// Independent telemetry for an integrated dome controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub dome: Option<DomeStatus>,
    /// It counts as unsafe for a drill, whatever it says.
    pub drill: bool,
    pub phase: SafetyPhase,
    /// Whether it lets the rig take frames, by what it says alone.
    pub permits: bool,
    pub reason: String,
    pub reading: Option<SafetyReading>,
    /// When it was last asked with success, and when a safe reading was last
    /// asked for, in milliseconds since the Unix epoch.
    pub answered_at_ms: Option<u64>,
    pub safe_at_ms: Option<u64>,
    /// So many in a row.
    pub failed_checks: u32,
    pub unsafe_readings: u32,
    pub safe_readings: u32,
    /// Someone answers for it until then, whatever it says.
    pub overridden_until_ms: Option<u64>,
}

/// What all sources together say.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum SafetyVerdict {
    /// Nothing watches the weather or the roof.
    Unwatched {},
    Safe {},
    /// It is safe again, and plans go on then.
    Settling {
        until_ms: u64,
    },
    Unsafe {
        reason: String,
    },
}

/// The rig's safety.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SafetyState {
    /// Local clearance at the mount's current position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub mount_limit: Option<String>,
    /// An incomplete rehearsal holds lights until the operator checks the rig.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rehearsal: Option<Box<crate::FlipReport>>,
    pub verdict: SafetyVerdict,
    pub sources: Vec<SafetySourceState>,
    /// Why the mount may not move, for the roof's sake.
    pub blocked: Option<String>,
    /// The rig is being stopped or parked, or a roof is moving.
    pub acting: bool,
    /// How far that is.
    pub step: Option<SafetyStep>,
    /// What did not work of it the last time, until it does.
    pub trouble: Option<String>,
}

/// Integrated following belongs to the controller. Capture never
/// computes a dome azimuth from telescope coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DomePhase {
    Checking,
    Unsupported,
    Unknown,
    Off,
    External,
    Starting,
    Following,
    Stopping,
    /// Following ended unexpectedly. Review before continuing.
    Interrupted,
    /// The controller did not confirm that following ended.
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DomeStatus {
    pub phase: DomePhase,
    pub observed_ms: Option<u64>,
    pub slaved: Option<bool>,
    pub moving: Option<bool>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FollowCheck {
    pub dome: String,
    pub mount: String,
    pub weather: Vec<String>,
    pub simulated: bool,
    pub confirmation: String,
    pub expires_ms: u64,
}

/// Fresh checks for the rig operator. A confirmation expires in seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoofCheck {
    pub roof: String,
    pub weather: Vec<String>,
    pub parked: Vec<String>,
    pub simulated: bool,
    pub confirmation: String,
    pub expires_ms: u64,
}

/// What is being done with the equipment for its safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SafetyStep {
    Warming,
    Stopping,
    Parking,
    Opening,
    Closing,
    /// Something did not work, and is tried again soon.
    Waiting,
}

/// Why the daemon saw to the equipment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SafetyCause {
    /// It was not safe.
    #[default]
    Unsafe,
    /// Someone asked for it.
    Asked,
    /// A plan's night was over.
    Dawn,
    /// Someone wanted to see that it works.
    Drill,
}

/// What the daemon did with the equipment for its safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SafetyAction {
    Stopped,
    Parked,
    /// Every roof that it may close is closed.
    Closed,
}

/// Has a source count as unsafe until the rig has done what it asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SafetyDrill {
    /// The source's name.
    pub source: String,
}

/// Answers for a source for a while, or no longer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SafetyOverride {
    /// The source's name.
    pub source: String,
    /// From now on, up to 720. 0 ends it.
    pub minutes: f64,
}

/// What one request to a source came to. It does not count for safety.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SafetyTest {
    pub reading: Option<SafetyReading>,
    /// Why there is no reading.
    pub problem: Option<String>,
    pub milliseconds: u32,
}

/// How a plan is started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct PlanStart {
    /// Someone stays with the rig tonight and watches the weather and the
    /// roof. Without it, a plan only starts if a safety source does.
    pub attended: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source(name: &str) -> SafetySource {
        serde_json::from_value(json!({
            "name": name, "kind": "monitor", "address": "http://a", "response": "park"
        }))
        .unwrap()
    }

    fn check(change: impl FnOnce(&mut SafetySettings)) -> Result<(), String> {
        let mut settings = SafetySettings {
            sources: vec![source("Rain"), source("Clouds")],
            ..Default::default()
        };
        change(&mut settings);
        settings.check()
    }

    #[test]
    fn a_source_says_what_it_leaves_out() {
        let rain = source("Rain");
        assert!(rain.enabled && !rain.connect && !rain.clears);
        // nothing that moves a roof is a default
        assert!(!rain.closes && !rain.simulated);
        assert_eq!((rain.device, rain.timing()), (0, SafetyTiming::default()));
        let roof = SafetySource {
            kind: SafetyKind::Roof,
            ..rain
        };
        assert_eq!(roof.timing().poll_seconds, 5.0);
        let none: SafetySettings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(none, SafetySettings::default());
        assert!(serde_json::from_value::<SafetySettings>(json!({"source": []})).is_err());
    }

    #[test]
    fn what_could_never_work_is_refused() {
        assert_eq!(check(|_| {}), Ok(()));
        let timing = |change: fn(&mut SafetyTiming)| {
            check(|s| {
                let mut timing = SafetyTiming::default();
                change(&mut timing);
                s.sources[1].timing = Some(timing);
            })
            .unwrap_err()
        };
        // too old before the next one comes
        assert!(timing(|t| t.max_age_seconds = 31.0).contains("Clouds"));
        assert!(timing(|t| t.poll_seconds = f64::NAN).contains("checks"));
        assert!(timing(|t| t.attempts = 0).contains("10 times"));
        assert!(timing(|t| t.safe_readings = 0).contains("in a row"));
        let same = check(|s| s.sources[1].name = "rain".into());
        assert!(same.unwrap_err().contains("Two"));
        assert!(check(|s| s.sources[0].name = " ".into()).is_err());
        assert!(check(|s| s.sources[0].clears = true).is_err());
        assert!(check(|s| s.resume_minutes = -1.0).is_err());

        let roof = |s: &mut SafetySettings, closes| {
            (s.sources[1].kind, s.sources[1].closes) = (SafetyKind::Roof, closes);
            s.sources[0].response = SafetyResponse::Close;
        };
        assert_eq!(check(|s| roof(s, true)), Ok(()));
        assert!(check(|s| roof(s, false)).unwrap_err().contains("none"));
        let off = check(|s| {
            roof(s, true);
            s.sources[1].enabled = false;
        });
        assert!(off.unwrap_err().contains("none"));
        let itself = check(|s| {
            roof(s, true);
            s.sources[1].response = SafetyResponse::Close;
        });
        assert!(itself.unwrap_err().contains("is a roof"));
        assert!(check(|s| s.sources[0].closes = true).is_err());
    }
}
