//! Paired measurements and closed-loop application of filter offsets.
//! Never infer slot identity from the display name alone.
use super::*;
use capture_types::{
    FilterOffsets, FilterWheelState, OffsetCommand, OffsetEstimate, OffsetSample, OffsetWork,
};

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    pub(super) slot: u32,
    pub(super) base: i32,
    pub(super) position: i32,
}

pub(super) struct Plan {
    profile: FilterOffsets,
    imaging: u32,
    measure: Option<(u32, u32)>,
}

fn reject(reason: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(reason.into())
}

pub(super) fn saved(rig: &Rig) -> Vec<FilterOffsets> {
    match rig.journal().last_of("filter_offsets_set") {
        Ok(Some(JournalEntry {
            record: JournalRecord::FilterOffsetsSet { profiles },
            ..
        })) => profiles,
        Err(e) => {
            tracing::error!(error=%e,"filter offsets unavailable");
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn known<'a>(
    rig: &'a Rig,
    camera: &DeviceId,
) -> Result<(&'a DeviceHandle, FilterWheelState, u32), DeviceError> {
    let wheel = rig
        .behind(camera, DeviceClass::FilterWheel)
        .ok_or_else(|| reject("Connect the filter wheel"))?;
    let snapshot = wheel.snapshot();
    if snapshot.connection == Connection::Connected
        && let Some(DeviceState::FilterWheel(state)) = snapshot.state
        && !state.moving
        && let Some(slot) = state
            .current
            .filter(|slot| (*slot as usize) < state.slots.len())
    {
        return Ok((wheel, state, slot));
    }
    Err(reject("Unknown filter position. Check the wheel"))
}

fn current(rig: &Rig, profile: &FilterOffsets) -> Result<u32, DeviceError> {
    let camera = &profile.request.camera;
    let (wheel, state, slot) = known(rig, camera)?;
    let focuser = rig
        .behind(camera, DeviceClass::Focuser)
        .ok_or_else(|| reject("Connect the focuser"))?;
    if wheel.id() != &profile.wheel
        || focuser.id() != &profile.focuser
        || state.slots != profile.slots
        || profile.reference as usize >= state.slots.len()
    {
        return Err(reject("Equipment changed. Review filter offsets"));
    }
    Ok(slot)
}

fn steps(p: &FilterOffsets, slot: u32) -> Result<i32, DeviceError> {
    p.steps(slot).ok_or_else(|| {
        reject(format!(
            "Measure {} or disable offsets",
            p.slots[slot as usize]
        ))
    })
}

fn goal(base: i32, steps: i32, max: i32) -> Result<i32, DeviceError> {
    base.checked_add(steps)
        .filter(|p| (0..=max).contains(p))
        .ok_or_else(|| reject(format!("Focus offset exceeds travel (0–{max})")))
}

#[test]
fn rejects_offsets_outside_travel_in_both_directions() {
    assert_eq!(goal(20, -20, 40).unwrap(), 0);
    assert_eq!(goal(20, 20, 40).unwrap(), 40);
    assert!(goal(20, -21, 40).is_err());
    assert!(goal(20, 21, 40).is_err());
    assert!(goal(i32::MAX, 1, i32::MAX).is_err());
}

fn verify(rig: &Rig, p: &FilterOffsets, slot: u32, position: i32) -> Result<(), DeviceError> {
    if current(rig, p)? != slot {
        return Err(reject("Imaging filter changed"));
    }
    let f = focuser_state(rig, &p.focuser)?;
    if f.moving || f.position != position || f.uncompensated {
        return Err(reject(format!(
            "Check focus and backlash. Expected {position}, found {}",
            f.position
        )));
    }
    Ok(())
}

fn save(
    rig: &Rig,
    latest: &mut Latest,
    camera: &DeviceId,
    profile: Option<FilterOffsets>,
) -> Result<(), DeviceError> {
    let mut profiles = latest.profiles.clone();
    profiles.retain(|p| &p.request.camera != camera);
    profiles.extend(profile);
    rig.record(JournalRecord::FilterOffsetsSet {
        profiles: profiles.clone(),
    })
    .map_err(|e| DeviceError::Storage(e.to_string()))?;
    latest.anchors.remove(camera);
    latest.profiles = profiles;
    Ok(())
}

impl Autofocus {
    pub fn offsets(&self) -> Vec<FilterOffsets> {
        lock(&self.latest).profiles.clone()
    }

    pub(super) fn active_offsets(&self, id: &DeviceId) -> Option<FilterOffsets> {
        lock(&self.latest)
            .profiles
            .iter()
            .find(|p| p.enabled && &p.request.camera == id)
            .cloned()
    }

    pub fn offset_command(
        &self,
        command: OffsetCommand,
    ) -> Result<Option<AutofocusRun>, DeviceError> {
        match command {
            OffsetCommand::Measure {
                request,
                reference,
                slot,
                pairs,
            } => {
                if reference == slot || !(2..=5).contains(&pairs) {
                    return Err(reject("Choose two filters and 2–5 pairs"));
                }
                let (run, _) = self.begin_with(
                    request,
                    None,
                    None,
                    Some(super::Calibration::Offsets {
                        reference,
                        slot,
                        pairs,
                    }),
                    false,
                )?;
                Ok(Some(run))
            }
            other => {
                let mut latest = lock(&self.latest);
                if latest.end.is_some() {
                    return Err(reject("Wait for autofocus"));
                }
                let (camera, next) = match other {
                    OffsetCommand::Enable { camera, enabled } => {
                        let mut profile = latest
                            .profiles
                            .iter()
                            .find(|p| p.request.camera == camera)
                            .cloned()
                            .ok_or_else(|| reject("Measure offsets first"))?;
                        if enabled {
                            current(&self.rig, &profile)?;
                            if profile.estimates.is_empty() {
                                return Err(reject("Measure offsets first"));
                            }
                        }
                        profile.enabled = enabled;
                        (camera, Some(profile))
                    }
                    OffsetCommand::Clear { camera } => (camera, None),
                    _ => unreachable!(),
                };
                save(&self.rig, &mut latest, &camera, next)?;
                Ok(None)
            }
        }
    }

    pub(super) fn plan_offsets(
        &self,
        request: &AutofocusRequest,
        focuser: &DeviceId,
        measure: Option<(u32, u32, u32)>,
    ) -> Result<Option<(Plan, OffsetWork)>, DeviceError> {
        let existing = lock(&self.latest)
            .profiles
            .iter()
            .find(|p| p.request.camera == request.camera)
            .cloned();
        if let Some((reference, slot, pairs)) = measure {
            let (wheel, state, imaging) = known(&self.rig, &request.camera)?;
            if reference as usize >= state.slots.len() || slot as usize >= state.slots.len() {
                return Err(reject("Unknown filter slot"));
            }
            let mut profile = existing.unwrap_or_else(|| FilterOffsets {
                request: request.clone(),
                wheel: wheel.id().clone(),
                focuser: focuser.clone(),
                slots: state.slots.clone(),
                reference,
                enabled: false,
                estimates: Vec::new(),
            });
            current(&self.rig, &profile)?;
            if profile.reference != reference {
                return Err(reject("Clear the previous reference first"));
            }
            profile.request = request.clone();
            profile.enabled = false;
            let name = state.slots[reference as usize].clone();
            return Ok(Some((
                Plan {
                    profile,
                    imaging,
                    measure: Some((slot, pairs)),
                },
                OffsetWork::Measure {
                    reference: name.clone(),
                    filter: state.slots[slot as usize].clone(),
                    pair: 1,
                    pairs,
                    through: name,
                },
            )));
        }
        let Some(profile) = existing.filter(|p| p.enabled) else {
            return Ok(None);
        };
        let imaging = current(&self.rig, &profile)?;
        let reference = profile.slots[profile.reference as usize].clone();
        let steps = steps(&profile, imaging)?;
        Ok(Some((
            Plan {
                profile,
                imaging,
                measure: None,
            },
            OffsetWork::Apply {
                reference,
                steps,
                imaging_slot: imaging,
                reference_position: None,
            },
        )))
    }
}

// The median resists a single poor sweep. Scatter still includes it.
fn estimate(slot: u32, samples: Vec<OffsetSample>) -> OffsetEstimate {
    let mut values: Vec<f64> = samples
        .iter()
        .map(|s| f64::from(s.filter_position) - f64::from(s.reference_position))
        .collect();
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let steps = ((values[(n - 1) / 2] + values[n / 2]) / 2.).round() as i32;
    let mean = values.iter().sum::<f64>() / n as f64;
    let scatter = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt();
    OffsetEstimate {
        slot,
        steps,
        samples,
        scatter,
    }
}

impl Sweep {
    async fn select(&mut self, p: &FilterOffsets, slot: u32, restore: bool) -> Result<(), Problem> {
        if current(&self.rig, p)? != slot {
            let name = p.slots[slot as usize].clone();
            self.stage(AutofocusStage::Switching { filter: name });
            let command = DeviceCommand::SelectFilter { slot };
            if restore {
                self.claim.restore(&p.wheel, command).await?
            } else {
                self.claim.command(&p.wheel, command).await?
            }
        }
        if current(&self.rig, p)? != slot {
            return Err(Problem("Filter did not reach its slot".into()));
        }
        Ok(())
    }

    async fn through(&mut self, p: &FilterOffsets, slot: u32) -> Result<(i32, f64), Problem> {
        if let Some(OffsetWork::Measure { through, .. }) = &mut self.run.offset {
            through.clone_from(&p.slots[slot as usize]);
        }
        self.select(p, slot, false).await?;
        self.run.points.clear();
        self.run.curve = None;
        self.run.start_hfr = None;
        self.stage(AutofocusStage::Starting {});
        let (position, hfr) = self.find().await?;
        verify(&self.rig, p, slot, position)?;
        Ok((position, hfr))
    }

    async fn offsets(&mut self, plan: &mut Plan) -> Result<AutofocusStage, Problem> {
        let p = &mut plan.profile;
        let imaging = plan.imaging;
        if let Some((slot, pairs)) = plan.measure {
            let mut samples = p
                .estimates
                .iter()
                .find(|e| e.slot == slot)
                .map(|e| e.samples.clone())
                .unwrap_or_default();
            for n in 1..=pairs {
                if let Some(OffsetWork::Measure { pair, .. }) = &mut self.run.offset {
                    *pair = n;
                }
                let (reference_position, reference_hfr) = self.through(p, p.reference).await?;
                let (filter_position, filter_hfr) = self.through(p, slot).await?;
                samples.push(OffsetSample {
                    at_ms: now_ms(),
                    reference_position,
                    reference_hfr,
                    filter_position,
                    filter_hfr,
                });
            }
            self.select(p, imaging, false).await?;
            self.move_to(self.run.start_position).await?;
            verify(&self.rig, p, imaging, self.run.start_position)?;
            if self.claim.ending() != Ending::None {
                return Err(Problem("Measurement stopped".into()));
            }
            samples.drain(..samples.len().saturating_sub(20));
            let measured = estimate(slot, samples);
            let stage = AutofocusStage::Measured {
                steps: measured.steps,
                scatter: measured.scatter,
            };
            p.estimates.retain(|e| e.slot != slot);
            p.estimates.push(measured);
            p.estimates.sort_by_key(|e| e.slot);
            save(
                &self.rig,
                &mut lock(&self.latest),
                &self.run.request.camera,
                Some(p.clone()),
            )?;
            return Ok(stage);
        }
        let (base, hfr) = self.through(p, p.reference).await?;
        let target = goal(base, steps(p, imaging)?, self.at.max_position)?;
        self.select(p, imaging, false).await?;
        if target != base {
            self.move_to(target).await?;
        }
        verify(&self.rig, p, imaging, target)?;
        if let Some(OffsetWork::Apply {
            reference_position, ..
        }) = &mut self.run.offset
        {
            *reference_position = Some(base)
        }
        Ok(AutofocusStage::Focused {
            position: target,
            hfr,
        })
    }

    pub(super) async fn run_sweep(&mut self) -> AutofocusStage {
        let Some(mut plan) = self.offset_plan.take() else {
            return match self.find().await {
                Ok((position, hfr)) => AutofocusStage::Focused { position, hfr },
                Err(Problem(reason)) => self.put_back(reason).await,
            };
        };
        match self.offsets(&mut plan).await {
            Ok(stage) => stage,
            Err(Problem(mut why)) => {
                // Cancel restores the original train. A hard stop forbids
                // every new movement, including a return to the old slot.
                let mut failed = false;
                if self.claim.ending() != Ending::Stopped
                    && let Err(Problem(reason)) =
                        self.select(&plan.profile, plan.imaging, true).await
                {
                    failed = true;
                    why.push_str(&format!(". Check imaging filter: {reason}"))
                }
                let stage = self.put_back(why.clone()).await;
                match stage {
                    AutofocusStage::Cancelled { position } if failed => AutofocusStage::Failed {
                        reason: why,
                        position,
                    },
                    _ => stage,
                }
            }
        }
    }
}

pub(super) fn finished(latest: &mut Latest, run: &AutofocusRun) {
    let id = &run.request.camera;
    latest.anchors.remove(id);
    if let (
        Some(OffsetWork::Apply {
            reference_position: Some(base),
            imaging_slot,
            ..
        }),
        AutofocusStage::Focused { position, .. },
    ) = (&run.offset, &run.stage)
        && latest
            .profiles
            .iter()
            .any(|p| p.enabled && &p.request.camera == id)
    {
        latest.anchors.insert(
            id.clone(),
            Anchor {
                slot: *imaging_slot,
                base: *base,
                position: *position,
            },
        );
    }
}

impl Autofocus {
    pub(super) fn effective(&self, id: &DeviceId) -> Option<AutofocusTriggers> {
        let l = lock(&self.latest);
        let saved = l.triggers.iter().find(|t| &t.request.camera == id);
        let profile = l
            .profiles
            .iter()
            .find(|p| p.enabled && &p.request.camera == id);
        if let Some(triggers) = saved.filter(|t| t.any() || profile.is_some()) {
            return Some(triggers.clone());
        }
        profile.map(|p| AutofocusTriggers {
            request: p.request.clone(),
            filter: false,
            hfr_percent: None,
            thermal: None,
            hfr_limit_px: None,
            degrees: None,
            minutes: None,
        })
    }

    /// After a successful reference sweep, later filters use an absolute
    /// position from the same anchor. Never accumulate rounded deltas.
    pub(super) async fn shift(&self, id: &DeviceId, stops: u64) -> Result<(), DeviceError> {
        let Some(p) = self.active_offsets(id) else {
            return Ok(());
        };
        let Some(anchor) = lock(&self.latest).anchors.get(id).copied() else {
            return Err(reject("Run AF to establish focus"));
        };
        let slot = current(&self.rig, &p)?;
        verify(&self.rig, &p, slot, anchor.position)?;
        if slot == anchor.slot {
            return Ok(());
        }
        let claim = Claim::take(
            self.rig.clone(),
            vec![id.clone(), p.wheel.clone(), p.focuser.clone()],
            "Filter offset",
        )?;
        let shift = steps(&p, slot)?;
        let state = focuser_state(&self.rig, &p.focuser)?;
        let position = goal(anchor.base, shift, state.max_position)?;
        let camera = self.rig.get(&id.0).ok_or_else(stopped)?;
        if camera.stops() != stops {
            return Err(stopped());
        }
        verify(&self.rig, &p, slot, anchor.position)?;
        if position != anchor.position {
            let guide = lock(&self.latest)
                .guider
                .as_ref()
                .and_then(std::sync::Weak::upgrade);
            let hold = match guide {
                Some(g) => g.hold_for_focus(id).await?,
                None => None,
            };
            let result = claim
                .command(&p.focuser, DeviceCommand::MoveFocuser { position })
                .await;
            if let Some(hold) = hold
                && claim.ending() != Ending::Stopped
            {
                hold.resume().await?;
            }
            result?;
        }
        verify(&self.rig, &p, slot, position)?;
        let entry = self
            .rig
            .record(JournalRecord::FocusShifted {
                camera: id.clone(),
                filter: p.slots[slot as usize].clone(),
                steps: shift,
                position,
            })
            .map_err(|e| DeviceError::Storage(e.to_string()))?;
        let mut latest = lock(&self.latest);
        if let Some(t) = latest.watches.get_mut(id).and_then(|w| w.thermal.as_mut()) {
            t.shift(position, entry.seq);
        }
        latest.anchors.insert(
            id.clone(),
            Anchor {
                position,
                slot,
                ..anchor
            },
        );
        Ok(())
    }

    /// Hold the wheel and focuser across the actual saved light. A manual
    /// operation between preparation and exposure cannot substitute a slot.
    pub(super) fn verified_train(&self, id: &DeviceId) -> Result<Option<Claim>, DeviceError> {
        let Some(p) = self.active_offsets(id) else {
            return Ok(None);
        };
        let claim = Claim::take(
            self.rig.clone(),
            vec![p.wheel.clone(), p.focuser.clone()],
            "Filter offset",
        )?;
        let anchor = lock(&self.latest)
            .anchors
            .get(id)
            .copied()
            .ok_or_else(|| reject("Run AF before taking lights"))?;
        verify(&self.rig, &p, anchor.slot, anchor.position)?;
        Ok(Some(claim))
    }
}
