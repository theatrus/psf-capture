//! A ZWO EAF focuser and EFW filter wheel, each through its own
//! `regain-device zwo eaf|efw serve` worker.
//!
//! The worker speaks newline JSON on its pipes: `identity`, `status`,
//! `move` and, for the EAF, `halt`. A move is acknowledged when it starts;
//! the worker then watches it, and latches a fault (and halts an EAF) if it
//! fails or runs past its time. These drivers wait for the move to end, so
//! a backlash leg is finished before the next one starts.
//!
//! regain never retries a write. A request that times out, or whose answer
//! is garbled, retires the worker: for a move its result is uncertain, and
//! for anything else the device is lost. A new worker is started for it by
//! itself, which only reads. No move is ever sent twice.

use crate::worker::{Retry, start};
use crate::{Connected, SEARCHING, Workers};
use anyhow::{Result, bail};
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, not_for};
use capture_types::{DeviceClass, DeviceCommand, DeviceState, FilterWheelState, FocuserState};
use regain_core::accessory::{AccessoryError, AccessoryWorker};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// How long a status or identity request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a move is checked while it runs.
const MOVE_POLL: Duration = Duration::from_millis(50);
/// How long a halted EAF may take to come to rest.
const HALT_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Eaf,
    Efw,
    Ofp2,
}

impl Kind {
    fn what(self) -> &'static str {
        match self {
            Self::Eaf => "the EAF",
            Self::Efw => "the EFW",
            Self::Ofp2 => "the OFP2",
        }
    }

    fn arg(self) -> &'static str {
        match self {
            Self::Eaf => "eaf",
            Self::Efw => "efw",
            Self::Ofp2 => "ofp2",
        }
    }

    /// The worker's own limit on a move, plus a margin: past it the worker
    /// has latched a fault, so waiting longer learns nothing.
    fn move_limit(self) -> Duration {
        match self {
            Self::Eaf => Duration::from_secs(610),
            Self::Efw => Duration::from_secs(70),
            Self::Ofp2 => unreachable!("cover motion is checked by the panel"),
        }
    }
}

/// One accessory, and its worker while it is connected.
struct Link {
    kind: Kind,
    workers: Workers,
    serial: Option<String>,
    open: Option<Open>,
    retry: Retry,
}

struct Open {
    worker: AccessoryWorker,
    runtime: tokio::runtime::Runtime,
    _connected: Connected,
}

impl Link {
    /// Connects nothing yet: the owner's first look does.
    fn new(workers: &Workers, kind: Kind, serial: Option<String>) -> Self {
        Self {
            kind,
            workers: workers.clone(),
            serial,
            open: None,
            retry: Retry::new(kind.what()),
        }
    }

    fn name(&self) -> String {
        let model = self.kind.arg().to_uppercase();
        match &self.serial {
            Some(serial) => format!("ZWO {model} ({serial})"),
            None => format!("ZWO {model}"),
        }
    }

    /// Starts the worker and opens the device with the serial, or the only
    /// one present.
    fn start(&self) -> Result<Open> {
        let connected = self.workers.connected()?;
        let vendor = if self.kind == Kind::Ofp2 {
            "deepskydad"
        } else {
            "zwo"
        };
        let mut arguments = vec![vendor.into(), self.kind.arg().into(), "serve".into()];
        if let Some(serial) = &self.serial {
            arguments.extend(["--serial".into(), serial.clone()]);
        }
        if self.workers.simulate() {
            arguments.push("--simulate".into());
        }
        let started = start(&self.workers, &arguments)?;
        let (mut worker, runtime) = (started.worker, started.runtime);
        let identity = runtime
            .block_on(worker.request_with_timeout(json!({"command": "identity"}), REQUEST_TIMEOUT));
        let identity = match identity {
            Ok(identity) => identity,
            Err(e) => return Err(started.said.explain(&runtime, e)),
        };
        let serial = identity["serial"].as_str().unwrap_or("unknown");
        if let Some(wanted) = &self.serial
            && !serial.eq_ignore_ascii_case(wanted)
        {
            bail!("Asked for serial {wanted}, and {serial} answered");
        }
        tracing::info!(serial, "{} is connected", self.kind.what());
        Ok(Open {
            worker,
            runtime,
            _connected: connected,
        })
    }

    /// One request. `moves` says whether it could have started motion,
    /// which decides what an unanswered request means.
    fn request(&mut self, request: Value, moves: bool) -> Result<Value, DeviceError> {
        let Some(Open {
            worker, runtime, ..
        }) = &mut self.open
        else {
            return Err(self.retry.lost());
        };
        let result = runtime.block_on(worker.request_with_timeout(request, REQUEST_TIMEOUT));
        let alive = worker.child.try_wait().is_ok_and(|exit| exit.is_none());
        result.map_err(|error| {
            let message = format!("{error:#}");
            match error.downcast_ref::<AccessoryError>() {
                Some(AccessoryError::CommandFailed(_)) if alive => DeviceError::Failed(message),
                Some(AccessoryError::InvalidRequest) => DeviceError::Rejected(message),
                _ => {
                    // the worker is retired: regain killed it, or it died
                    self.open = None;
                    let lost = self.retry.gone(message.clone());
                    if moves {
                        DeviceError::Uncertain(message)
                    } else {
                        lost
                    }
                }
            }
        })
    }

    /// Connects the device if it is not, and it is time to try.
    fn status(&mut self) -> Result<Value, DeviceError> {
        if self.workers.searching() {
            if self.open.is_some() {
                self.close();
                self.retry.let_go(SEARCHING);
            }
            return Err(self.retry.lost());
        }
        if self.open.is_none() && self.retry.due() {
            match self.start() {
                Ok(open) => {
                    self.open = Some(open);
                    self.retry.connected();
                }
                Err(e) => return Err(self.retry.failed(&e)),
            }
        }
        let kind = self.kind;
        status(kind, &mut |request, moves| self.request(request, moves))
    }

    /// Starts a move to `position` and waits for it to end there. An
    /// interrupt halts it; an EFW has no halt, so its caller gives none.
    fn move_to(&mut self, position: i64, interrupt: Option<&Interrupt>) -> Result<(), DeviceError> {
        let kind = self.kind;
        run_move(
            kind,
            &mut |request, moves| self.request(request, moves),
            position,
            interrupt,
        )
    }

    fn close(&mut self) {
        if let Some(open) = self.open.take() {
            // closing its input stops the worker, which halts an EAF
            open.runtime.block_on(open.worker.close());
        }
    }
}

/// Sends one request to the worker; see [`Link::request`].
type Request<'a> = dyn FnMut(Value, bool) -> Result<Value, DeviceError> + 'a;

fn status(kind: Kind, request: &mut Request) -> Result<Value, DeviceError> {
    let status = request(json!({"command": "status"}), false)?;
    match status["fault"].as_str() {
        Some(fault) => Err(DeviceError::Failed(format!(
            "The {} latched a fault: {fault}",
            kind.arg().to_uppercase()
        ))),
        None => Ok(status),
    }
}

/// Halts an EAF. If it does not confirm, it may still be moving.
fn halt(request: &mut Request) -> Result<(), DeviceError> {
    match request(json!({"command": "halt"}), true) {
        Ok(_) => Ok(()),
        Err(DeviceError::Failed(m)) => Err(DeviceError::Uncertain(m)),
        Err(e) => Err(e),
    }
}

fn run_move(
    kind: Kind,
    request: &mut Request,
    position: i64,
    interrupt: Option<&Interrupt>,
) -> Result<(), DeviceError> {
    request(json!({"command": "move", "position": position}), true)?;
    let mut limit = kind.move_limit();
    let mut deadline = Instant::now() + limit;
    let mut halted = false;
    loop {
        if !halted && interrupt.is_some_and(Interrupt::is_raised) {
            halt(request)?;
            halted = true;
            limit = HALT_LIMIT;
            deadline = Instant::now() + limit;
        }
        // a failed status read here leaves the motion's end unknown
        let status = status(kind, request).map_err(|e| match e {
            DeviceError::Lost(m) => DeviceError::Uncertain(m),
            other => other,
        })?;
        let settled = status["target"].is_null() && status["moving"] == false;
        if settled {
            let at = &status["position"];
            return if at.as_i64() == Some(position) {
                Ok(())
            } else if halted {
                Err(DeviceError::Aborted(format!(
                    "The move to {position} was aborted at {at}"
                )))
            } else {
                Err(DeviceError::Failed(format!(
                    "The move stopped at {at} instead of {position}"
                )))
            };
        }
        if Instant::now() > deadline {
            return Err(DeviceError::Uncertain(format!(
                "The move to {position} did not end within {} s",
                limit.as_secs()
            )));
        }
        match interrupt {
            Some(interrupt) if !halted => {
                interrupt.sleep(MOVE_POLL);
            }
            _ => std::thread::sleep(MOVE_POLL),
        }
    }
}

fn number(status: &Value, key: &str) -> Result<i64, DeviceError> {
    status[key]
        .as_i64()
        .ok_or_else(|| DeviceError::Failed(format!("The worker's status has no {key}")))
}

/// A ZWO EAF. Wrap it in [`capture_device::Compensated`] for backlash; the
/// EAF's own firmware compensation is its `backlash` setting, which this
/// driver leaves as it finds it.
pub struct RegainFocuser {
    /// Its travel, once it is known.
    max: Option<i32>,
    link: Link,
}

impl RegainFocuser {
    /// The EAF with `serial`, or the only one present. It is connected by
    /// the owner's first look, and again whenever it is lost.
    pub fn new(workers: &Workers, serial: Option<String>) -> Self {
        Self {
            max: None,
            link: Link::new(workers, Kind::Eaf, serial),
        }
    }

    /// The process that has the EAF, while it is connected.
    pub fn worker_id(&self) -> Option<u32> {
        self.link.open.as_ref()?.worker.child.id()
    }
}

impl Driver for RegainFocuser {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Focuser,
            name: self.link.name(),
            backend: self.link.workers.backend(),
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let status = self.link.status()?;
        let position = number(&status, "position")?;
        let max = i32::try_from(number(&status, "max_step")?)
            .map_err(|_| DeviceError::Failed("The EAF reported an impossible travel".into()))?;
        self.max = Some(max);
        Ok(DeviceState::Focuser(FocuserState {
            can_abort: None,
            position: i32::try_from(position)
                .map_err(|_| DeviceError::Failed(format!("Impossible position {position}")))?,
            max_position: max,
            moving: status["moving"] == true,
            temperature_compensation: status["temperature_compensation"].as_bool(),
            temperature_c: status["temperature_c"].as_f64(),
            last_direction: None,
            approach: None,
            overshoot: 0,
            uncompensated: false,
        }))
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::MoveFocuser { position } => {
                if let Some(max) = self.max
                    && !(0..=max).contains(&position)
                {
                    return Err(DeviceError::Rejected(format!(
                        "Position {position} is outside the EAF's travel, 0 to {max}"
                    )));
                }
                self.link.move_to(i64::from(position), Some(interrupt))
            }
            DeviceCommand::Abort {} => {
                halt(&mut |request, moves| self.link.request(request, moves))
            }
            _ => Err(not_for(DeviceClass::Focuser, command)),
        }
    }

    fn close(&mut self) {
        self.link.close();
    }
}

/// A ZWO EFW. Slots count from 0, as capture's do; regain's worker counts
/// them the same way.
pub struct RegainFilterWheel {
    /// The filters that were named, from the first slot on.
    names: Vec<String>,
    /// How many slots it has, once that is known.
    slots: Option<u32>,
    link: Link,
}

impl RegainFilterWheel {
    /// The EFW with `serial`, or the only one present. `names` are the
    /// filters by slot; missing names are "Filter N". It is connected by the
    /// owner's first look, and again whenever it is lost.
    pub fn new(workers: &Workers, serial: Option<String>, names: Vec<String>) -> Self {
        Self {
            names,
            slots: None,
            link: Link::new(workers, Kind::Efw, serial),
        }
    }
}

impl Driver for RegainFilterWheel {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::FilterWheel,
            name: self.link.name(),
            backend: self.link.workers.backend(),
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let status = self.link.status()?;
        let position = number(&status, "position")?;
        let slots = u32::try_from(number(&status, "slots")?).unwrap_or_default();
        if self.names.len() > slots as usize {
            return Err(DeviceError::Failed(format!(
                "{} filters are named, and the wheel has {slots} slots",
                self.names.len()
            )));
        }
        self.slots = Some(slots);
        let name = |i| self.names.get(i as usize).cloned();
        Ok(DeviceState::FilterWheel(FilterWheelState {
            slots: (0..slots)
                .map(|i| name(i).unwrap_or_else(|| format!("Filter {}", i + 1)))
                .collect(),
            current: u32::try_from(position).ok(),
            moving: status["moving"] == true,
        }))
    }

    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::SelectFilter { slot } => {
                if let Some(slots) = self.slots
                    && slot >= slots
                {
                    return Err(DeviceError::Rejected(format!(
                        "The wheel has {slots} slots, counted from 0"
                    )));
                }
                self.link.move_to(i64::from(slot), None)
            }
            _ => Err(not_for(DeviceClass::FilterWheel, command)),
        }
    }

    fn close(&mut self) {
        self.link.close();
    }
}

/// Deep Sky Dad motorized cover and lamp, addressed by USB serial.
pub struct RegainPanel(Link);

impl RegainPanel {
    pub fn new(workers: &Workers, serial: String) -> Self {
        Self(Link::new(workers, Kind::Ofp2, Some(serial)))
    }

    /// The same OFP2 protocol in process for a hardware-free demo rig.
    pub fn simulated() -> Result<impl Driver> {
        use regain_deepskydad::ofp2::{Panel, simulation::Simulation};
        Ok(capture_device::panel::Panel::new(SimulatedPanel(
            Panel::new(Simulation::default())?,
        )))
    }
}

impl capture_device::panel::Control for RegainPanel {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::CoverCalibrator,
            name: "Deep Sky Dad OFP2".into(),
            backend: self.0.workers.backend(),
        }
    }

    fn read(&mut self) -> Result<capture_types::PanelState, DeviceError> {
        panel_status(self.0.status()?)
    }
    fn apply(&mut self, action: capture_device::panel::Action) -> Result<(), DeviceError> {
        use capture_device::panel::Action;
        let request = match action {
            Action::Cover(true) => json!({"command":"open"}),
            Action::Cover(false) => json!({"command":"close"}),
            Action::Halt => json!({"command":"halt"}),
            Action::Lamp(0) => json!({"command":"off"}),
            Action::Lamp(n) => json!({"command":"on","brightness":n}),
        };
        self.0.request(request, true).map(drop)
    }
    fn close(&mut self) {
        self.0.close();
    }
}

fn panel_status(status: Value) -> Result<capture_types::PanelState, DeviceError> {
    use capture_types::{CoverPosition, LampState, PanelState};
    #[derive(serde::Deserialize)]
    struct Report {
        cover: String,
        cover_moving: Option<bool>,
        calibrator_on: bool,
        light_on: bool,
        brightness: u32,
        max_brightness: u32,
    }
    let state: Report = serde_json::from_value(status)
        .map_err(|e| DeviceError::Failed(format!("OFP2 status: {e}")))?;
    let cover = match (state.cover.as_str(), state.cover_moving) {
        (_, Some(true)) => CoverPosition::Moving,
        ("open", Some(false)) => CoverPosition::Open,
        ("closed", Some(false)) => CoverPosition::Closed,
        (_, Some(false)) => CoverPosition::Unknown,
        _ => CoverPosition::Error,
    };
    let lamp = if state.light_on
        && state.calibrator_on
        && (1..=state.max_brightness).contains(&state.brightness)
    {
        LampState::Ready
    } else if !state.calibrator_on && !state.light_on {
        LampState::Off
    } else {
        LampState::Unknown
    };
    Ok(PanelState {
        cover,
        lamp,
        brightness: Some(if lamp == LampState::Off {
            0
        } else {
            state.brightness
        }),
        max_brightness: Some(state.max_brightness),
    })
}

struct SimulatedPanel(
    regain_deepskydad::ofp2::Panel<regain_deepskydad::ofp2::simulation::Simulation>,
);
impl capture_device::panel::Control for SimulatedPanel {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::CoverCalibrator,
            name: "Simulated panel".into(),
            backend: capture_types::Backend::Simulator,
        }
    }
    fn read(&mut self) -> Result<capture_types::PanelState, DeviceError> {
        let state = self
            .0
            .status()
            .map_err(|e| DeviceError::Failed(e.to_string()))?;
        panel_status(json!(state))
    }
    fn apply(&mut self, action: capture_device::panel::Action) -> Result<(), DeviceError> {
        use capture_device::panel::Action;
        match action {
            Action::Cover(open) => self.0.move_cover(open),
            Action::Halt => self.0.halt(),
            Action::Lamp(0) => self.0.light_off(),
            Action::Lamp(n) => self.0.light_on(
                u16::try_from(n).map_err(|_| DeviceError::Rejected("Check brightness".into()))?,
            ),
        }
        .map_err(|e| DeviceError::Failed(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A worker's EAF that moves 100 steps for each status it is asked,
    /// and coasts 10 more after a halt. An abort arrives at `abort_at`.
    fn follow(abort_at: Option<i64>, halt_answers: bool) -> (Result<(), DeviceError>, Vec<String>) {
        let interrupt = Interrupt::default();
        let (mut at, mut target, mut sent) = (0, None, Vec::new());
        let result = run_move(
            Kind::Eaf,
            &mut |request, _| {
                let command = request["command"].as_str().unwrap();
                match command {
                    "move" => target = request["position"].as_i64(),
                    "halt" if !halt_answers => {
                        return Err(DeviceError::Failed("no halt".into()));
                    }
                    "halt" => {
                        at += 10;
                        target = None;
                    }
                    _ => {
                        if let Some(end) = target {
                            at = (at + 100).min(end);
                            target = (at < end).then_some(end);
                        }
                        if abort_at == Some(at) {
                            interrupt.raise();
                        }
                        return Ok(json!({
                            "position": at, "target": target,
                            "moving": target.is_some(), "fault": null,
                        }));
                    }
                }
                sent.push(command.to_owned());
                Ok(Value::Null)
            },
            500,
            Some(&interrupt),
        );
        (result, sent)
    }

    #[test]
    fn an_abort_halts_the_move_where_it_is() {
        let (result, sent) = follow(Some(200), true);
        assert_eq!(
            result,
            Err(DeviceError::Aborted(
                "The move to 500 was aborted at 210".into()
            ))
        );
        assert_eq!(sent, ["move", "halt"], "one halt is enough");
    }

    #[test]
    fn a_move_without_an_abort_is_not_halted() {
        assert_eq!(follow(None, true), (Ok(()), vec!["move".to_owned()]));
    }

    #[test]
    fn a_halt_that_fails_leaves_the_move_uncertain() {
        assert!(matches!(
            follow(Some(200), false).0,
            Err(DeviceError::Uncertain(_))
        ));
    }
}
