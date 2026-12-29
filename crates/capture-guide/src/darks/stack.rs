//! Streaming integer mean as in Tomoshibi's DarkFrame::average. A
//! 64-frame stack needs one accumulator, independent of exposure count.
use super::{Entry, exposure, file, key, near};
use capture_device::{Frame, Rig};
use capture_types::{GuideDark, GuideDarkJob, GuideDarkMode};
use tomoshibi::{
    GuideFrame,
    darks::{DarkFrame, DefectMapBuilder},
};

#[derive(Default)]
pub(super) struct Stack {
    first: Option<Entry>,
    sum: Vec<u32>,
    count: u32,
}

impl Stack {
    pub fn add(&mut self, rig: &Rig, job: &GuideDarkJob, frame: &Frame) -> Result<(), String> {
        if frame.pixels.len() > file::MAX_PIXELS {
            return Err("Use a smaller guide frame".into());
        }
        if exposure(frame) != job.exposure_ms {
            return Err("Camera changed dark exposure".into());
        }
        let identity = key(rig, &job.camera, frame)?;
        let sensor = &frame.sensor;
        if let Some(first) = &self.first {
            if first.key != identity {
                return Err("Camera settings changed during the stack".into());
            }
            if !near(first.dark.temperature_c, sensor.temperature_c) {
                return Err("Wait for the camera temperature to settle".into());
            }
        } else {
            self.sum = vec![0; frame.pixels.len()];
            self.first = Some(Entry {
                dark: GuideDark {
                    id: job.id,
                    camera: job.camera.clone(),
                    model: sensor.model.clone(),
                    exposure_ms: job.exposure_ms,
                    frames: job.total,
                    width: frame.summary.width,
                    height: frame.summary.height,
                    settings: frame.summary.settings,
                    temperature_c: sensor.temperature_c,
                    gain: sensor.gain,
                    offset: sensor.offset,
                    median: 0,
                    hot: 0,
                    cold: 0,
                    mode: GuideDarkMode::Off,
                    problem: None,
                },
                key: identity,
                digest: String::new(),
                bytes: 0,
            });
        }
        for (total, &value) in self.sum.iter_mut().zip(frame.pixels.iter()) {
            *total += u32::from(value);
        }
        self.count += 1;
        Ok(())
    }

    pub fn finish(self, job: &GuideDarkJob) -> Result<(Entry, DarkFrame), String> {
        let mut entry = self.first.ok_or("Empty stack")?;
        let dark = &mut entry.dark;
        if self.count != job.total {
            return Err("Incomplete stack".into());
        }
        let pixels = self
            .sum
            .into_iter()
            .map(|v| (v / self.count) as u16)
            .collect();
        let frame = GuideFrame::new(dark.width as usize, dark.height as usize, pixels)
            .map_err(|e| e.to_string())?;
        let master = DarkFrame::new(frame, dark.exposure_ms, dark.frames);
        dark.median = master.median();
        if dark.median == u16::MAX {
            return Err("Saturated dark. Check the camera cover".into());
        }
        let map = DefectMapBuilder::new(&master);
        dark.hot = map.hot_count() as u32;
        dark.cold = map.cold_count() as u32;
        Ok((entry, master))
    }
}
