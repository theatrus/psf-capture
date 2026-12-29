//! Sees to the equipment once it is not safe.
//!
//! This goes past whoever uses the rig, and through the same commands. It
//! acts once for each time that a source becomes unsafe, and only on a rig
//! in use: a person who goes on after that, or who is at a rig that stands
//! still, is left to it.
//!
//! Closing the roof is different in two ways. An open roof is reason enough,
//! even over a rig that stands still. And what does not work is tried again
//! for as long as a source asks for it.
//!
//! A roof that the telescope does not fit under closes only once every mount
//! has said, for a while, that it is parked. From then on nothing may move a
//! mount, and if one moves all the same, the roof is stopped.

use crate::Shared;
use crate::roof::Roof;
use capture_device::{DeviceError, DeviceHandle};
use capture_types::{
    Connection, DeviceClass, DeviceCommand, DeviceState, ImageType, JournalRecord, MountState,
    PositionState, RoofState, SafetyAction, SafetyCause, SafetyResponse, SafetySource, SafetyStep,
};
use futures_util::future::{join, join_all};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// How often a mount that goes on is told to stop, and one that does not
/// park is told to.
const TRIES: u32 = 5;
/// How often a roof that does not close at the end of a night is told to.
const DAWN_TRIES: u32 = 20;
/// For how long a mount has to go on saying that it is parked. Its owner may
/// still have a command from before.
const CONFIRMS: Duration = Duration::from_secs(1);
const GLANCE: Duration = Duration::from_millis(50);

fn mount(device: &DeviceHandle) -> Option<MountState> {
    let now = device.snapshot();
    match now.state {
        Some(DeviceState::Mount(m)) if now.connection == Connection::Connected => Some(m),
        _ => None,
    }
}

/// Whether a camera looks at something else than the sky.
fn calibrates(device: &DeviceHandle) -> bool {
    use ImageType::{Bias, Dark, Flat};
    matches!(
        device.snapshot().running,
        Some(DeviceCommand::Expose {
            image_type: Bias | Dark | Flat,
            ..
        })
    )
}

fn exposes(device: &DeviceHandle) -> bool {
    let running = device.snapshot().running;
    matches!(running, Some(DeviceCommand::Expose { .. })) && !calibrates(device)
}

impl Shared {
    fn in_use(&self) -> bool {
        let devices = self.rig.devices().iter();
        let moves = |m: MountState| m.tracking || m.slewing;
        self.enlisted.load(Ordering::SeqCst) > 0
            || devices
                .into_iter()
                .any(|d| mount(d).is_some_and(moves) || exposes(d))
    }

    /// Does what is owed or asked for, for as long as the daemon runs.
    pub(crate) async fn supervise(self: Arc<Self>) {
        let (mut changes, mut requests) = (self.owed.subscribe(), self.asked.subscribe());
        loop {
            // what is not safe comes first
            let owed = tokio::select! {
                biased;
                owed = changes.wait_for(Option::is_some) => match owed {
                    Ok(owed) => *owed,
                    Err(_) => return,
                },
                asked = requests.wait_for(Option::is_some) => match asked {
                    Ok(_) => None,
                    Err(_) => return,
                },
            };
            match owed {
                Some(wanted) => {
                    // A newly unsafe source must cancel a queued opening for
                    // good, even if the weather recovers during a close.
                    let opening = {
                        let mut now = self.lock();
                        now.busy = true;
                        now.offer = None;
                        now.opening.is_some()
                    };
                    if opening && let Some(crate::Job::Open(open)) = self.asked.send_replace(None) {
                        self.end_opening(*open, Some("Safety took over".into()));
                    }
                    self.see_to_what_is_owed(wanted).await;
                }
                None => {
                    let Some(asked) = self.asked.send_replace(None) else {
                        continue;
                    };
                    match asked {
                        crate::Job::Protect(asked) => {
                            self.job(asked.wanted, asked.cause, asked.warm).await;
                        }
                        crate::Job::Open(open) => self.open(*open).await,
                    }
                }
            }
            // A weather action can interrupt shutdown. Its halt also
            // cancels pending cooler commands. Finish them after it has
            // secured the rig, before releasing manual controls.
            if self.lock().finish_cooling {
                self.look();
                if self.owed.borrow().is_none() {
                    self.lock().finish_cooling = false;
                    if let Some(problem) = self.coolers_off(None, self.people()).await {
                        self.lock().trouble = Some((problem, SafetyCause::Asked));
                    }
                }
            }
            let mut now = self.lock();
            now.busy = now.finish_cooling || self.asked.borrow().is_some();
            (now.closing, now.step) = (false, None);
            drop(now);
            // takes back what is owed, unless there is more by now
            self.look();
        }
    }

    async fn see_to_what_is_owed(self: &Arc<Self>, wanted: SafetyResponse) {
        let (acted, drill) = {
            let now = self.lock();
            let real = now.enabled().any(|w| w.asks() && !w.drill);
            let drill = now.enabled().any(|w| w.drill) && !real;
            (now.acted, drill)
        };
        let mut uses = acted || drill || self.in_use();
        if !uses && wanted == SafetyResponse::Close {
            uses = self.a_roof_may_be_open().await;
        }
        if uses {
            let cause = match drill {
                true => SafetyCause::Drill,
                false => SafetyCause::Unsafe,
            };
            self.job(wanted, cause, false).await;
        }
        let mut now = self.lock();
        now.done = now.done.max(Some(wanted));
        now.acted |= uses;
        // what is known of a source begins anew after a drill
        for i in 0..now.watched.len() {
            if now.watched[i].drill {
                let mut new = crate::Watched::new(now.next_id(), now.watched[i].source.clone());
                self.watch(&mut new);
                now.watched[i] = new;
            }
        }
    }

    /// Does one thing, and again if it has to be.
    async fn job(&self, wanted: SafetyResponse, cause: SafetyCause, warm: bool) {
        let began = Instant::now();
        let closes = wanted == SafetyResponse::Close;
        {
            let mut now = self.lock();
            (now.busy, now.closing, now.trouble) = (true, closes, None);
        }
        self.look();
        let people = self.people();
        let (mut parks, mut tries, mut last) = (0, 0u32, None);
        loop {
            tries += 1;
            let (action, mut problem) = match closes {
                true => self.close(&mut parks, tries, people).await,
                false => self.act(wanted).await,
            };
            let ramp = if warm && problem.is_none() {
                self.lock().settings.warm_up
            } else {
                None
            };
            if warm && let Some(e) = self.coolers_off(ramp, people).await {
                problem = Some(problem.map_or(e.clone(), |p| format!("{p}. {e}")));
            }
            if tries == 1 || problem != last {
                match &problem {
                    Some(problem) => tracing::error!(?action, ?cause, problem, "for safety"),
                    None => tracing::warn!(?action, ?cause, "for safety"),
                }
                self.record(JournalRecord::SafetyActed {
                    action,
                    problem: problem.clone(),
                    cause,
                    seconds: Some(began.elapsed().as_secs_f64()),
                });
            }
            {
                let mut now = self.lock();
                now.trouble = problem.clone().map(|p| (p, cause));
                now.step = Some(SafetyStep::Waiting);
            }
            let again = closes
                && problem.is_some()
                && match cause {
                    SafetyCause::Unsafe => true,
                    SafetyCause::Dawn => tries < DAWN_TRIES,
                    // a person sees that it did not work
                    SafetyCause::Asked | SafetyCause::Drill => false,
                };
            last = problem;
            if !again || self.people() != people {
                return;
            }
            self.look();
            let end = Instant::now() + self.pace.wait(tries);
            while Instant::now() < end {
                tokio::time::sleep(GLANCE).await;
                let asks = cause == SafetyCause::Dawn
                    || self.lock().asked_for() == Some(SafetyResponse::Close);
                if !asks || self.people() != people {
                    return;
                }
            }
        }
    }

    fn step(&self, step: SafetyStep) {
        self.lock().step = Some(step);
        self.look();
    }

    /// How often people have stopped the rig or a mount.
    pub(super) fn people(&self) -> u64 {
        let mounts = self.mounts().map(DeviceHandle::stops_by_people);
        self.stops.load(Ordering::SeqCst) + mounts.sum::<u64>()
    }

    pub(super) fn mounts(&self) -> impl Iterator<Item = &DeviceHandle> {
        let devices = self.rig.devices().iter();
        devices.filter(|d| d.info().class == DeviceClass::Mount)
    }

    pub(super) fn roof(&self, source: SafetySource) -> Roof {
        Roof::new(source, self.pace.roof)
    }

    fn closable(&self) -> Vec<SafetySource> {
        self.lock().settings.closable().cloned().collect()
    }

    /// Whether one of the roofs that may be closed is not known to be.
    async fn a_roof_may_be_open(&self) -> bool {
        let states = self
            .closable()
            .into_iter()
            .map(async |source| self.roof(source).state().await);
        let states = join_all(states).await;
        states.iter().any(|s| *s != Ok(RoofState::Closed))
    }

    /// Parks, and closes every roof that may be closed. `parks` counts how
    /// often it was tried to park.
    async fn close(
        &self,
        parks: &mut u32,
        tries: u32,
        people: u64,
    ) -> (SafetyAction, Option<String>) {
        let (free, under): (Vec<_>, Vec<_>) = self.closable().into_iter().partition(|s| s.clears);
        let parked = async {
            // it may not yet be known that the roof is open
            let blocked = self.lock().blocked().is_some();
            if *parks >= TRIES || (blocked && tries > 1) {
                return (SafetyAction::Stopped, None);
            }
            if blocked {
                return self.act(SafetyResponse::Stop).await;
            }
            *parks += 1;
            self.act(SafetyResponse::Park).await
        };
        let stopped = || self.stopped_since(people);
        let closed = join_all(free.into_iter().map(|roof| self.close_one(roof, stopped())));
        // these need not wait for the mount
        let ((action, problem), closed) = join(parked, closed).await;
        let mut problems: Vec<_> = problem.into_iter().collect();
        problems.extend(closed.into_iter().flatten());
        problems.extend(self.close_over_mounts(under, people).await);
        match problems.is_empty() {
            true => (SafetyAction::Closed, None),
            false => (action, Some(problems.join(". "))),
        }
    }

    /// Closes the roofs that the telescope may be in the way of.
    async fn close_over_mounts(&self, roofs: Vec<SafetySource>, people: u64) -> Vec<String> {
        let mut problems = Vec::new();
        let mut open = Vec::new();
        for source in roofs {
            match self.roof(source.clone()).state().await {
                Ok(RoofState::Closed) => self.saw_closed(&source.name),
                Ok(_) => open.push(source),
                Err(why) => problems.push(format!("{} was not closed. {why}", source.name)),
            }
        }
        if open.is_empty() {
            return problems;
        }
        let names: Vec<_> = open.iter().map(|s| s.name.as_str()).collect();
        let names = names.join(" and ");
        if self.people() != people {
            problems.push(format!("{names} was not closed. Someone stopped it"));
            return problems;
        }
        // before the mount is looked at, so that nothing moves it afterwards
        self.lock().still = true;
        match self.out_of_the_way(&open).await {
            Ok(()) => {
                let stop = || self.stopped_or_moved(people);
                let closed = open.into_iter().map(|roof| self.close_one(roof, stop()));
                problems.extend(join_all(closed).await.into_iter().flatten());
            }
            Err(why) => problems.push(format!("{names} was not closed. {why}")),
        }
        self.lock().still = false;
        problems
    }

    /// Whether every mount says, and goes on saying, that it is parked.
    pub(super) async fn out_of_the_way(&self, roofs: &[SafetySource]) -> Result<(), String> {
        if !self.lock().real_mount && !roofs.iter().all(|r| r.simulated) {
            let why = "The mount is a simulated one, which does not say where the telescope is";
            return Err(why.into());
        }
        if self.mounts().next().is_none() {
            return Err("No mount says that it is parked".into());
        }
        let from = Instant::now();
        loop {
            let mut confirmed = true;
            for device in self.mounts() {
                let name = &device.info().name;
                let now = device.snapshot();
                let parked = mount(device).is_some_and(|m| m.parked && !m.slewing && !m.tracking);
                if !parked || now.motion_blocked {
                    return Err(format!("{name} does not say that it is parked"));
                }
                if mount(device).is_none_or(|m| m.position_state == PositionState::Unknown) {
                    return Err(format!("{name} does not know where it points"));
                }
                let read = now.read_at.is_some_and(|at| at >= from + CONFIRMS);
                confirmed &= read && now.running.is_none();
            }
            if confirmed {
                return Ok(());
            }
            if from.elapsed() > CONFIRMS + self.pace.stops {
                return Err("The mount has not said for a while that it is parked".into());
            }
            tokio::time::sleep(GLANCE).await;
        }
    }

    /// Closes one roof. What went wrong, if anything did.
    async fn close_one(
        &self,
        source: SafetySource,
        stop: impl Future<Output = String>,
    ) -> Option<String> {
        let name = source.name.clone();
        let mut roof = self.roof(source);
        if roof.state().await != Ok(RoofState::Closed) {
            self.step(SafetyStep::Closing);
            let roof = name.clone();
            self.record(JournalRecord::RoofClosing { roof });
        }
        match roof.close(stop).await {
            Ok(()) => {
                self.saw_closed(&name);
                None
            }
            Err(why) => Some(format!("{name} is not closed. {why}")),
        }
    }

    /// Ends once a person has stopped the rig or a mount.
    async fn stopped_since(&self, people: u64) -> String {
        while self.people() == people {
            tokio::time::sleep(GLANCE).await;
        }
        "Someone stopped it".into()
    }

    /// Ends once a person has, or once a mount moves although it may not.
    async fn stopped_or_moved(&self, people: u64) -> String {
        let moved = async {
            loop {
                for device in self.mounts() {
                    // one that cannot be reached is where it was
                    if mount(device).is_some_and(|m| !m.parked || m.slewing || m.tracking) {
                        let _ = device.halt().await;
                        let name = &device.info().name;
                        return format!("{name} left its park position, so the roof was stopped");
                    }
                }
                tokio::time::sleep(GLANCE).await;
            }
        };
        tokio::select! {
            why = self.stopped_since(people) => why,
            why = moved => why,
        }
    }

    /// A normal shutdown may ease the setpoint up. Never cool a sensor
    /// further to start its ramp, or move the target beyond its limits.
    async fn ramp(
        d: &DeviceHandle,
        policy: capture_types::WarmUp,
        stops: u64,
    ) -> Result<(), DeviceError> {
        let Some(DeviceState::Camera(c)) = d.snapshot().state else {
            return Ok(());
        };
        let Some(cooler) = c.cooler else {
            return Ok(());
        };
        let (Some(start), Some(current)) = (cooler.target_c, c.temperature_c) else {
            return Ok(());
        };
        if !current.is_finite()
            || c.temperature_at_ms
                .is_none_or(|at| capture_device::frame::now_ms().abs_diff(at) > 15_000)
        {
            return Ok(());
        }
        let from = start.max(current.ceil() as i32).max(-100);
        let to = policy.to_c.min(cooler.max_c);
        if from >= to {
            return Ok(());
        }
        let began = tokio::time::Instant::now();
        let span = Duration::from_secs(u64::from(policy.seconds));
        let n = (to - from) as u32;
        for index in 1..=n {
            tokio::time::sleep_until(began + span.mul_f64(f64::from(index) / f64::from(n))).await;
            let now = d.snapshot();
            if now.connection != Connection::Connected {
                return Err(DeviceError::Failed("Camera disconnected".into()));
            }
            let Some(DeviceState::Camera(c)) = now.state else {
                break;
            };
            if c.cooler.and_then(|t| t.target_c).is_none() {
                break;
            }
            let target_c = from + index as i32;
            if c.temperature_c.is_some_and(|v| v > f64::from(target_c)) {
                continue;
            }
            d.protect(DeviceCommand::Cool { target_c }, Some(stops))
                .await?;
        }
        Ok(())
    }

    /// Ends cooling on all cameras concurrently. A new safety obligation
    /// interrupts the ramp and never waits on the cooler command.
    async fn coolers_off(
        &self,
        ramp: Option<capture_types::WarmUp>,
        people: u64,
    ) -> Option<String> {
        let cools = |d: &&DeviceHandle| {
            matches!(d.snapshot().state, Some(DeviceState::Camera(c))
                if c.cooler.is_some_and(|c| c.target_c.is_some()))
        };
        let cameras: Vec<_> = self.rig.devices().iter().filter(cools).collect();
        if cameras.is_empty() {
            return None;
        }
        if ramp.is_some() {
            self.step(SafetyStep::Warming);
        }
        let off = cameras.into_iter().map(async |d| {
            // A dark is no reason to keep cooling.
            let _ = d.halt().await;
            let stops = d.stops();
            let mut problem = None;
            if let Some(policy) = ramp {
                tokio::select! {
                    biased;
                    _ = self.stopped_since(people) => {},
                    result = Self::ramp(d, policy, stops) => if let Err(e) = result {
                        problem = Some(format!("{} warm-up interrupted. {e}", d.info().name));
                    },
                }
            }
            if let Err(e) = d.protect(DeviceCommand::CoolerOff {}, Some(stops)).await {
                problem = Some(format!("{} still cools: {e}", d.info().name));
            }
            problem
        });
        let mut owed = self.owed.subscribe();
        let result = tokio::select! {
            biased;
            _ = async { let _ = owed.wait_for(Option::is_some).await; } => {
                self.lock().finish_cooling = true;
                return None;
            }
            result = join_all(off) => result,
        };
        let failed: Vec<_> = result.into_iter().flatten().collect();
        (!failed.is_empty()).then(|| failed.join(". "))
    }

    async fn act(&self, wanted: SafetyResponse) -> (SafetyAction, Option<String>) {
        self.rig.cancel_power_change();
        self.step(SafetyStep::Stopping);
        // before anything ends because of it
        self.acts.fetch_add(1, Ordering::SeqCst);
        let devices = self.rig.devices();
        // Issue the accessory stops immediately but never make a mount
        // wait for a lamp or rotator's acknowledgement. The owner still
        // excludes a park from simultaneous physical cover motion.
        let accessory_stops = join_all(
            devices
                .iter()
                .filter(|d| {
                    matches!(
                        d.info().class,
                        DeviceClass::Rotator | DeviceClass::CoverCalibrator
                    )
                })
                .map(async |d| (d, d.halt().await)),
        );
        let secure = async {
            let ends = devices.iter().filter(|d| match d.info().class {
                DeviceClass::Mount | DeviceClass::Focuser => true,
                DeviceClass::Camera => !calibrates(d),
                _ => false,
            });
            let mut problems = Vec::new();
            for (device, ended) in join_all(ends.map(async |d| (d, d.halt().await))).await {
                // a mount has another chance
                if let Err(e) = ended
                    && device.info().class != DeviceClass::Mount
                {
                    problems.push(format!("{} may go on: {e}", device.info().name));
                }
            }
            let mut action = SafetyAction::Stopped;
            for device in self.mounts() {
                let (did, problem) = self.see_to(device, wanted).await;
                action = did;
                problems.extend(problem);
            }
            (action, problems)
        };
        let (stops, (action, mut problems)) = join(accessory_stops, secure).await;
        for (device, ended) in stops {
            if let Err(e) = ended {
                problems.push(format!("{} may go on: {e}", device.info().name));
            }
        }
        let problem = (!problems.is_empty()).then(|| problems.join(". "));
        (action, problem)
    }

    /// Parks a mount, or else has it stand still.
    async fn see_to(
        &self,
        device: &DeviceHandle,
        wanted: SafetyResponse,
    ) -> (SafetyAction, Option<String>) {
        // whatever had it lets go of it
        let _ = tokio::time::timeout(self.pace.stops, device.free()).await;
        let mut problem = None;
        if wanted == SafetyResponse::Park {
            match self.park(device).await {
                Ok(()) => return (SafetyAction::Parked, None),
                Err(e) => problem = Some(format!("{} did not park: {e}", device.info().name)),
            }
        }
        let still = || mount(device).is_some_and(|m| !m.tracking && !m.slewing);
        for _ in 0..TRIES {
            if still() {
                return (SafetyAction::Stopped, problem);
            }
            // on its way to park, it may not take the other
            let halted = match mount(device).is_none_or(|m| m.slewing) {
                true => device.halt().await,
                false => Ok(()),
            };
            let stop = DeviceCommand::Tracking { enabled: false };
            if let Err(e) = halted.and(device.protect(stop, None).await) {
                tracing::warn!(error = %e, "the mount does not stop yet");
            }
            let stands = async {
                while !still() {
                    tokio::time::sleep(GLANCE).await;
                }
            };
            let _ = tokio::time::timeout(self.pace.stops, stands).await;
        }
        let moves = format!("{} may still be moving", device.info().name);
        let problem = problem.map_or(moves.clone(), |p| format!("{p}. {moves}"));
        (SafetyAction::Stopped, Some(problem))
    }

    async fn park(&self, device: &DeviceHandle) -> Result<(), DeviceError> {
        let there = || mount(device).is_some_and(|m| m.parked && !m.slewing);
        if there() {
            return Ok(());
        }
        self.step(SafetyStep::Parking);
        device.protect(DeviceCommand::Park {}, None).await?;
        let stops = device.stops();
        let arrives = async {
            loop {
                if there() {
                    return Ok(());
                }
                // the roof may close on its way
                let blocked = self.lock().blocked();
                if let Some(why) = blocked {
                    let halted = device.halt().await;
                    let why = format!("It was stopped on its way. {why}");
                    return halted.and(Err(DeviceError::Failed(why)));
                }
                if device.stops() != stops {
                    let why = "Someone stopped it on its way";
                    return Err(DeviceError::Aborted(why.into()));
                }
                tokio::time::sleep(GLANCE).await;
            }
        };
        let arrived = tokio::time::timeout(self.pace.parks, arrives).await;
        arrived.unwrap_or_else(|_| {
            let minutes = self.pace.parks.as_secs() / 60;
            let why = format!("It had not after {minutes} minutes");
            Err(DeviceError::Failed(why))
        })
    }
}
