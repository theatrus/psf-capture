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
//! for anything else the device is lost until it reconnects.

use crate::{Workers, connect_apart, runtime};
use anyhow::{Context, Result, bail};
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, not_for};
use capture_types::{
    Backend, DeviceClass, DeviceCommand, DeviceState, FilterWheelState, FocuserState,
};
use regain_core::accessory::{AccessoryError, AccessoryWorker};
use serde_json::{Value, json};
use std::process::Stdio;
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
}

impl Kind {
    fn arg(self) -> &'static str {
        match self {
            Self::Eaf => "eaf",
            Self::Efw => "efw",
        }
    }

    /// The worker's own limit on a move, plus a margin: past it the worker
    /// has latched a fault, so waiting longer learns nothing.
    fn move_limit(self) -> Duration {
        match self {
            Self::Eaf => Duration::from_secs(610),
            Self::Efw => Duration::from_secs(70),
        }
    }
}

/// One accessory worker and the runtime that drives its pipes.
struct Link {
    kind: Kind,
    // None once retired
    worker: Option<AccessoryWorker>,
    runtime: tokio::runtime::Runtime,
}

impl Link {
    fn open(workers: &Workers, kind: Kind, serial: Option<&str>) -> Result<(Self, Value)> {
        let runtime = runtime()?;
        let mut command = tokio::process::Command::new(workers.executable());
        command.args(["zwo", kind.arg(), "serve"]);
        if let Some(serial) = serial {
            command.args(["--serial", serial]);
        }
        if workers.simulate() {
            command.arg("--simulate");
        }
        command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut worker = runtime.block_on(async {
            let child = command
                .spawn()
                .with_context(|| format!("Could not start {}", workers.executable().display()))?;
            AccessoryWorker::new(child)
        })?;
        let identity = runtime.block_on(
            worker.request_with_timeout(json!({"command": "identity"}), REQUEST_TIMEOUT),
        )?;
        if let Some(wanted) = serial
            && !identity["serial"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(wanted))
        {
            bail!(
                "Asked for serial {wanted}, and the {} answered as {}",
                kind.arg().to_uppercase(),
                identity["serial"]
            );
        }
        Ok((
            Self {
                kind,
                worker: Some(worker),
                runtime,
            },
            identity,
        ))
    }

    /// One request. `moves` says whether it could have started motion,
    /// which decides what an unanswered request means.
    fn request(&mut self, request: Value, moves: bool) -> Result<Value, DeviceError> {
        let Some(worker) = self.worker.as_mut() else {
            return Err(DeviceError::Lost(
                "The worker was retired after an unanswered request; reconnect the device".into(),
            ));
        };
        let result = self
            .runtime
            .block_on(worker.request_with_timeout(request, REQUEST_TIMEOUT));
        let alive = worker.child.try_wait().is_ok_and(|exit| exit.is_none());
        result.map_err(|error| {
            let message = format!("{error:#}");
            match error.downcast_ref::<AccessoryError>() {
                Some(AccessoryError::CommandFailed(_)) if alive => DeviceError::Failed(message),
                Some(AccessoryError::InvalidRequest) => DeviceError::Rejected(message),
                _ => {
                    // the worker is retired: regain killed it, or it died
                    self.worker = None;
                    if moves {
                        DeviceError::Uncertain(message)
                    } else {
                        DeviceError::Lost(message)
                    }
                }
            }
        })
    }

    fn status(&mut self) -> Result<Value, DeviceError> {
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
        if let Some(worker) = self.worker.take() {
            // closing its input stops the worker, which halts an EAF
            self.runtime.block_on(worker.close());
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

fn describe(model: &str, identity: &Value) -> String {
    match identity["serial"].as_str() {
        Some(serial) => format!("{model} ({serial})"),
        None => model.to_owned(),
    }
}

/// A ZWO EAF. Wrap it in [`capture_device::Compensated`] for backlash; the
/// EAF's own firmware compensation is its `backlash` setting, which this
/// driver leaves as it finds it.
pub struct RegainFocuser {
    name: String,
    max: i32,
    link: Link,
}

impl RegainFocuser {
    /// Starts the worker and opens the EAF with `serial`, or the only one
    /// present. Blocks until it answers.
    pub fn connect(workers: &Workers, serial: Option<String>) -> Result<Self> {
        let workers = workers.clone();
        connect_apart(move || {
            let (mut link, identity) = Link::open(&workers, Kind::Eaf, serial.as_deref())?;
            let status = link.status()?;
            let max = number(&status, "max_step")?;
            Ok(Self {
                name: describe("ZWO EAF", &identity),
                max: i32::try_from(max).context("The EAF reported an impossible travel")?,
                link,
            })
        })
    }
}

impl Driver for RegainFocuser {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Focuser,
            name: self.name.clone(),
            backend: Backend::Regain,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let status = self.link.status()?;
        let position = number(&status, "position")?;
        if let Some(max) = status["max_step"]
            .as_i64()
            .and_then(|m| i32::try_from(m).ok())
        {
            self.max = max;
        }
        Ok(DeviceState::Focuser(FocuserState {
            position: i32::try_from(position)
                .map_err(|_| DeviceError::Failed(format!("Impossible position {position}")))?,
            max_position: self.max,
            moving: status["moving"] == true,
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
                if !(0..=self.max).contains(&position) {
                    return Err(DeviceError::Rejected(format!(
                        "Position {position} is outside the EAF's travel, 0 to {}",
                        self.max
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
    name: String,
    names: Vec<String>,
    link: Link,
}

impl RegainFilterWheel {
    /// Starts the worker and opens the EFW with `serial`, or the only one
    /// present. `names` are the filters by slot; missing names are
    /// "Filter N". Blocks until it answers.
    pub fn connect(workers: &Workers, serial: Option<String>, names: Vec<String>) -> Result<Self> {
        let workers = workers.clone();
        connect_apart(move || {
            let (mut link, identity) = Link::open(&workers, Kind::Efw, serial.as_deref())?;
            let status = link.status()?;
            let slots = number(&status, "slots")?;
            if names.len() as i64 > slots {
                bail!(
                    "{} filter names were given for a wheel with {slots} slots",
                    names.len()
                );
            }
            let names = (0..slots)
                .map(|i| {
                    names
                        .get(i as usize)
                        .cloned()
                        .unwrap_or_else(|| format!("Filter {}", i + 1))
                })
                .collect();
            Ok(Self {
                name: describe("ZWO EFW", &identity),
                names,
                link,
            })
        })
    }
}

impl Driver for RegainFilterWheel {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::FilterWheel,
            name: self.name.clone(),
            backend: Backend::Regain,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let status = self.link.status()?;
        let position = number(&status, "position")?;
        Ok(DeviceState::FilterWheel(FilterWheelState {
            slots: self.names.clone(),
            current: u32::try_from(position).ok(),
            moving: status["moving"] == true,
        }))
    }

    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::SelectFilter { slot } => {
                if slot as usize >= self.names.len() {
                    return Err(DeviceError::Rejected(format!(
                        "The wheel has slots 0 to {}",
                        self.names.len() - 1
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
