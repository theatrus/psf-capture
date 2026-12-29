//! Render at most two views concurrently, independent of analysis.
//! Take a slot before loading from disk or pinning a live frame.

use capture_device::Frame;
pub use capture_imaging::preview::{MAX_SIDE, View};
use capture_imaging::worker::{Deadline, Worker};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, OwnedMutexGuard};

#[derive(Clone)]
pub struct Pool([Arc<Mutex<Renderer>>; 2]);

pub struct Renderer(Option<Worker>);

impl Pool {
    pub fn new(program: Option<PathBuf>) -> Self {
        Self(std::array::from_fn(|_| {
            let worker = program
                .as_ref()
                .map(|path| Worker::new(path.clone(), vec!["worker".into()], Deadline::default()));
            Arc::new(Mutex::new(Renderer(worker)))
        }))
    }

    /// One request holds the slot through the read, render and reply.
    /// Dropping a cancelled waiter relinquishes both queue positions.
    pub async fn acquire(&self) -> OwnedMutexGuard<Renderer> {
        tokio::select! {
            biased;
            renderer = self.0[0].clone().lock_owned() => renderer,
            renderer = self.0[1].clone().lock_owned() => renderer,
        }
    }
}

impl Renderer {
    pub fn render(
        &mut self,
        frame: &Frame,
        view: View,
        max_side: usize,
    ) -> Result<Vec<u8>, String> {
        match &mut self.0 {
            Some(worker) => worker.preview(frame, view, max_side),
            None => view.render(frame, max_side),
        }
    }
}

/// One request pins one frame. The browser cannot race two exposures
/// or have to ask for a tile after its source has gone away.
pub fn guide_view(
    renderer: &mut Renderer,
    camera: capture_types::DeviceId,
    inspection: capture_guide::Inspection,
) -> Result<capture_types::GuideView, String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use capture_types::{GuideStar, GuideView};
    let frame = &inspection.frame;
    let image = STANDARD.encode(renderer.render(frame, View::default(), 896)?);
    let star = if let Some(s) = inspection.star() {
        let center_x = (s.x.round() as usize).min(frame.width - 1);
        let center_y = (s.y.round() as usize).min(frame.height - 1);
        let x = center_x
            .saturating_sub(15)
            .min(frame.width.saturating_sub(31));
        let y = center_y
            .saturating_sub(15)
            .min(frame.height.saturating_sub(31));
        let width = 31.min(frame.width);
        let height = 31.min(frame.height);
        let tile = View::tile(x, y, width, height, false);
        let crop = STANDARD.encode(renderer.render(frame, tile, MAX_SIDE)?);
        let i = center_y * frame.width + x;
        Some(GuideStar {
            x: s.x,
            y: s.y,
            snr: s.snr,
            hfd: s.hfd,
            mass: s.mass,
            peak: s.peak,
            saturated: capture_guide::Inspection::saturated(&s),
            crop,
            left: x as u32,
            top: y as u32,
            profile: frame.pixels[i..i + width].to_vec(),
        })
    } else {
        None
    };
    Ok(GuideView {
        camera,
        frame: frame.summary.clone(),
        source: inspection.source,
        image,
        star,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn waiting_for_a_preview_can_be_cancelled_without_reserving_a_slot() {
        let pool = Pool::new(None);
        let first = pool.acquire().await;
        let second = pool.acquire().await;
        assert!(
            timeout(Duration::from_millis(20), pool.acquire())
                .await
                .is_err()
        );
        drop(second);
        let next = timeout(Duration::from_secs(1), pool.acquire())
            .await
            .unwrap();
        drop(first);
        let last = timeout(Duration::from_secs(1), pool.acquire())
            .await
            .unwrap();
        drop((next, last));
    }
}
