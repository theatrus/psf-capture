//! A guiding session takes one immutable correction. File access ends
//! before calibration starts. Recheck each capture, including temperature.
use super::{Entry, Library, exposure, file, key, near};
use capture_device::{Frame, Rig};
use capture_types::{DeviceId, GuideCorrection, GuideDarkMode};
use std::sync::{Arc, Mutex};
use tomoshibi::{
    GuideFrame,
    darks::{DarkFrame, DefectMap, DefectMapBuilder, remove_defects, subtract_dark},
};

type Report = Arc<Mutex<Option<GuideCorrection>>>;

pub(crate) struct Corrector {
    entry: Entry,
    method: Method,
    report: Report,
}

enum Method {
    Dark(DarkFrame),
    Defects(DefectMap),
}

fn matches(rig: &Rig, item: &Entry, frame: &Frame) -> Result<(), String> {
    if item.key != key(rig, &item.dark.camera, frame)? {
        return Err("Guide dark settings differ".into());
    }
    if exposure(frame) != item.dark.exposure_ms {
        return Err("Guide dark exposure differs".into());
    }
    if !near(item.dark.temperature_c, frame.sensor.temperature_c) {
        return Err("Guide dark temperature differs".into());
    }
    Ok(())
}

impl Library {
    pub(crate) fn prepare(
        &self,
        rig: &Rig,
        camera: &DeviceId,
        frame: &Frame,
        report: Report,
    ) -> Option<Corrector> {
        let entries = self.state().entries.clone();
        let mut skipped = None;
        let mut enabled: Vec<_> = entries
            .into_iter()
            .rev()
            .filter(|e| e.dark.mode != GuideDarkMode::Off && &e.dark.camera == camera)
            .collect();
        let delta = |entry: &Entry| {
            (entry.dark.temperature_c.unwrap_or_default()
                - frame.sensor.temperature_c.unwrap_or_default())
            .abs()
        };
        enabled.sort_by(|a, b| delta(a).total_cmp(&delta(b)));
        for entry in enabled {
            let id = entry.dark.id;
            if let Err(why) = matches(rig, &entry, frame) {
                if skipped.is_none() {
                    skipped = Some(GuideCorrection {
                        id,
                        mode: GuideDarkMode::Off,
                        problem: Some(why),
                    });
                }
                continue;
            }
            let mode = entry.dark.mode;
            let result = self
                .dir()
                .map_err(|e| e.to_string())
                .and_then(|dir| file::load(dir, &entry));
            let master = match result {
                Ok(master) => master,
                Err(why) => {
                    let mut state = self.state();
                    if let Some(item) = state.entries.iter_mut().find(|e| e.dark.id == id) {
                        item.dark.problem = Some(why.clone());
                        state.publish(rig);
                    }
                    skipped = Some(GuideCorrection {
                        id,
                        mode: GuideDarkMode::Off,
                        problem: Some(why),
                    });
                    break;
                }
            };
            let method = match mode {
                GuideDarkMode::Dark => Method::Dark(master),
                GuideDarkMode::Defects => Method::Defects(DefectMapBuilder::new(&master).build()),
                GuideDarkMode::Off => unreachable!(),
            };
            *report.lock().unwrap_or_else(|e| e.into_inner()) = Some(GuideCorrection {
                id,
                mode,
                problem: None,
            });
            return Some(Corrector {
                entry,
                method,
                report,
            });
        }
        *report.lock().unwrap_or_else(|e| e.into_inner()) = skipped;
        None
    }
}

impl Corrector {
    pub(crate) fn apply(&self, rig: &Rig, frame: &Frame, light: &mut GuideFrame) {
        let result = matches(rig, &self.entry, frame).and_then(|()| match &self.method {
            Method::Dark(master) => subtract_dark(light, master, None).map_err(|e| e.to_string()),
            Method::Defects(map) => {
                remove_defects(light, map, None);
                Ok(())
            }
        });
        let mode = if result.is_ok() {
            self.entry.dark.mode
        } else {
            GuideDarkMode::Off
        };
        *self.report.lock().unwrap_or_else(|e| e.into_inner()) = Some(GuideCorrection {
            id: self.entry.dark.id,
            mode,
            problem: result.err(),
        });
    }
}
