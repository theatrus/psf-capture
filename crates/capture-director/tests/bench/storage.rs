//! Block the publisher after it has the exact byte count and checksum.
use super::*;
use capture_device::images::{Saved, Stage};
use std::sync::mpsc;

pub struct Disk {
    images: ImageFolder,
    latch: Mutex<Option<(usize, mpsc::Receiver<()>)>>,
    pub full: AtomicBool,
}

impl Disk {
    pub fn new(images: ImageFolder) -> Self {
        Self {
            images,
            latch: Mutex::default(),
            full: AtomicBool::default(),
        }
    }

    pub fn stall(&self) -> mpsc::Sender<()> {
        self.stall_after(0)
    }

    pub fn stall_after(&self, skip: usize) -> mpsc::Sender<()> {
        let (tx, rx) = mpsc::channel();
        *self.latch.lock().unwrap() = Some((skip, rx));
        tx
    }
}

impl Images for Disk {
    fn ready(&self) -> Result<(), String> {
        if self.full.load(Ordering::SeqCst) {
            return Err("Disk full".into());
        }
        self.images.ready()
    }
    fn write_deadline(&self) -> Duration {
        if matches!(*self.latch.lock().unwrap(), Some((0, _))) {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(30)
        }
    }
    fn save(&self, exposure: &Exposure) -> Result<Saved, String> {
        self.images.save(exposure)
    }
    fn save_tracked(&self, exposure: &Exposure, stage: &mut Stage<'_>) -> Result<Saved, String> {
        let blocked = {
            let mut latch = self.latch.lock().unwrap();
            match latch.as_mut() {
                Some((skip, _)) if *skip > 0 => {
                    *skip -= 1;
                    None
                }
                _ => latch.take().map(|(_, rx)| rx),
            }
        };
        self.images.save_tracked(exposure, &mut |path, saved| {
            stage(path, saved)?;
            if let Some(rx) = &blocked
                && saved.is_some()
            {
                rx.recv_timeout(PATIENCE).map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }
    fn path(&self, file: &str) -> Option<std::path::PathBuf> {
        self.images.path(file)
    }
    fn load(&self, saved: &Saved, issued: u64) -> Result<Frame, String> {
        self.images.load(saved, issued)
    }
    fn new_folder(&self, camera: &DeviceId, kind: ImageType, at: u64) -> Result<String, String> {
        self.images.new_folder(camera, kind, at)
    }
    fn save_beside(&self, folder: &str, name: &str, bytes: &[u8]) -> Result<Saved, String> {
        self.images.save_beside(folder, name, bytes)
    }
}
