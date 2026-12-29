//! One absolute focus check at the boundary of a saved light. Only a
//! matching science receipt or completed focus sweep supplies evidence.
use super::{Autofocus, lock, stopped};
use capture_device::{DeviceError, DeviceHandle};
use capture_types::{AutofocusReason, AutofocusRun, AutofocusStage, FrameAnalysis, FrameSummary};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

#[derive(Default, Debug)]
pub(super) enum Quality {
    #[default]
    Unchecked,
    Pending {
        sequence: u64,
        bin: u32,
    },
    Light(Option<f64>),
    Verified {
        px: f64,
        live: bool,
        exceeded: bool,
    },
    Failed,
}

fn hold(why: impl Into<String>) -> DeviceError {
    DeviceError::FocusHold(why.into())
}

impl Quality {
    pub fn after(run: &AutofocusRun, live: bool) -> Self {
        match run.stage {
            AutofocusStage::Focused { hfr, .. } if run.guide_error.is_none() => Self::Verified {
                px: hfr,
                live,
                exceeded: run.hfr_limit_px.is_some_and(|limit| hfr > limit),
            },
            AutofocusStage::Measured { .. } | AutofocusStage::Calibrated {} => Self::Unchecked,
            _ if run.hfr_limit_px.is_some()
                || matches!(run.reason, Some(AutofocusReason::HfrLimit { .. })) =>
            {
                Self::Failed
            }
            _ => Self::Unchecked,
        }
    }

    pub fn took(&mut self, frame: &FrameSummary) {
        let bin = frame.settings.as_ref().and_then(|s| s.bin).unwrap_or(1);
        *self = if frame.mount_moved || frame.guide_lost {
            Self::Light(None)
        } else {
            Self::Pending {
                sequence: frame.sequence,
                bin,
            }
        };
    }

    pub fn measured(&mut self, analysis: &FrameAnalysis) {
        let Self::Pending { sequence, bin } = *self else {
            return;
        };
        let px = match analysis {
            FrameAnalysis::Done { sequence: n, stats } if *n == sequence => stats
                .hfr
                .filter(|h| h.stars >= super::triggers::FEWEST_STARS)
                .map(|h| h.median * f64::from(bin))
                .filter(|n| n.is_finite() && *n > 0.),
            FrameAnalysis::Failed { sequence: n, .. } if *n == sequence => None,
            _ => return,
        };
        *self = Self::Light(px);
    }

    /// A verified failure remains a hold across both calls to ready and a
    /// daemon restart. A good result from a previous night still needs a
    /// new check. A failed sweep is never silently retried on Resume.
    pub fn required(
        &self,
        limit: Option<f64>,
        paused: bool,
    ) -> Result<Option<AutofocusReason>, DeviceError> {
        let Some(limit_px) = limit else {
            return Ok(None);
        };
        let measured_px = match *self {
            Self::Verified {
                px, exceeded: true, ..
            } if px > limit_px => {
                return Err(hold(format!(
                    "HFR {px:.2} px exceeds {limit_px:.2} px. Check focus"
                )));
            }
            Self::Verified { px, .. } if px > limit_px => Some(px),
            Self::Verified { live: true, .. } => return Ok(None),
            Self::Light(Some(px)) if px <= limit_px => return Ok(None),
            Self::Light(Some(px)) => Some(px),
            Self::Pending { .. } | Self::Light(None) => {
                return Err(hold("No usable HFR. Check stars and run AF"));
            }
            Self::Failed => return Err(hold("Focus unverified. Run AF")),
            Self::Unchecked | Self::Verified { live: false, .. } => None,
        };
        if paused {
            return Err(hold("AF paused. Run AF to check HFR"));
        }
        Ok(Some(AutofocusReason::HfrLimit {
            measured_px,
            limit_px,
        }))
    }
}

impl Autofocus {
    /// The measurement worker runs asynchronously. Wait only if an
    /// absolute limit needs the last receipt, with no device claims held.
    pub(super) async fn await_quality(
        &self,
        camera: &DeviceHandle,
        measured: &mut broadcast::Receiver<FrameAnalysis>,
        stops: u64,
    ) -> Result<(), DeviceError> {
        let began = Instant::now();
        loop {
            if camera.stops() != stops || *self.closing.borrow() {
                return Err(stopped());
            }
            let pending = {
                let mut latest = lock(&self.latest);
                let watch = latest.watches.entry(camera.id().clone()).or_default();
                matches!(watch.quality, Quality::Pending { .. })
            };
            if !pending {
                return Ok(());
            }
            if began.elapsed() > Duration::from_secs(20) {
                return Err(hold("HFR timed out. Check stars and run AF"));
            }
            match tokio::time::timeout(Duration::from_millis(100), measured.recv()).await {
                Ok(Ok(analysis)) => lock(&self.latest)
                    .watches
                    .entry(camera.id().clone())
                    .or_default()
                    .measured(&analysis),
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Err(hold("Camera offline. Check focus"));
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) | Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::{FrameHfr, FrameStats};
    #[test]
    fn the_limit_uses_native_pixels_of_the_matching_light() {
        let mut q = Quality::Pending {
            sequence: 20,
            bin: 2,
        };
        let measured = |n| FrameAnalysis::Done {
            sequence: n,
            stats: FrameStats {
                hfr: Some(FrameHfr {
                    median: 2.,
                    spread: 0.1,
                    stars: 50,
                }),
                ..FrameStats::default()
            },
        };
        q.measured(&measured(19));
        assert!(matches!(q, Quality::Pending { .. }));
        q.measured(&measured(20));
        assert!(matches!(
            q.required(Some(3.), false).unwrap(),
            Some(AutofocusReason::HfrLimit {
                measured_px: Some(4.),
                limit_px: 3.
            })
        ));
        assert!(q.required(Some(4.), false).unwrap().is_none());
        assert!(q.required(Some(3.), true).is_err());
        assert!(q.required(None, true).unwrap().is_none());
    }
}
