//! Saved lights belong to the pointing that produced them. Camera sequence
//! numbers restart at boot. Journal command IDs do not.

use capture_astro::separation_arcsec;
use capture_device::Rig;
use capture_types::{CenterOn, FrameSolve, FrameSummary, JournalRecord};
use std::collections::BTreeSet;
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

pub(super) struct Drift {
    solves: Receiver<(u64, FrameSolve)>,
    pending: BTreeSet<u64>,
    displaced: bool,
}

impl Drift {
    pub(super) fn new(solves: Receiver<(u64, FrameSolve)>) -> Self {
        Self {
            solves,
            pending: BTreeSet::new(),
            displaced: false,
        }
    }

    pub(super) fn captured(&mut self, frame: &FrameSummary) {
        if !frame.mount_moved
            && let Some(id) = frame.capture_id
        {
            self.pending.insert(id);
        }
    }

    /// Discard outstanding work from the previous pointing, including
    /// solutions that arrive after this correction.
    pub(super) fn centered(&mut self) {
        self.pending.clear();
        self.displaced = false;
    }

    pub(super) fn correction_due(&mut self, rig: &Rig, target: &CenterOn) -> bool {
        loop {
            let (issued, solve) = match self.solves.try_recv() {
                Ok(solved) => solved,
                Err(TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            };
            if !self.pending.remove(&issued) {
                continue;
            }
            if let FrameSolve::Solved { solution, .. } = solve {
                let off_arcsec = separation_arcsec(
                    (target.ra_hours * 15., target.dec_degrees),
                    (solution.ra_hours * 15., solution.dec_degrees),
                );
                if off_arcsec > target.tolerance_arcsec {
                    self.displaced = true;
                    let record = JournalRecord::PointingDrift {
                        issued,
                        off_arcsec,
                        tolerance_arcsec: target.tolerance_arcsec,
                    };
                    if let Err(error) = rig.record(record) {
                        tracing::error!(%error, "recording pointing drift");
                    }
                }
            }
        }
        self.displaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::PlateSolution;

    #[test]
    fn only_an_outstanding_light_on_this_pointing_can_trigger_a_correction() {
        let rig = Rig::in_memory().unwrap();
        let target = CenterOn {
            angle: None,
            name: None,
            ra_hours: 23.9999,
            dec_degrees: 0.,
            filter: None,
            seconds: 1.,
            tolerance_arcsec: 30.,
        };
        let (send, recv) = tokio::sync::broadcast::channel(10);
        let mut drift = Drift::new(recv);
        let solve = |issued, ra_hours| {
            send.send((
                issued,
                FrameSolve::Solved {
                    sequence: 1,
                    solution: PlateSolution {
                        ra_hours,
                        dec_degrees: 0.,
                        scale_arcsec: 1.,
                        rotation_degrees: 0.,
                        mirrored: false,
                        matched_stars: 20,
                        rms_arcsec: 0.2,
                        mount_offset_arcsec: None,
                    },
                },
            ))
            .unwrap()
        };
        drift.pending.extend([1, 2, 3]);
        solve(1, 0.0001);
        solve(111, 2.);
        assert!(!drift.correction_due(&rig, &target));
        solve(2, 23.99);
        assert!(drift.correction_due(&rig, &target));
        assert!(drift.correction_due(&rig, &target));
        drift.centered();
        solve(3, 12.);
        assert!(!drift.correction_due(&rig, &target));
        assert_eq!(
            rig.journal().recent_of("pointing_drift", 10).unwrap().len(),
            1
        );
    }
}
