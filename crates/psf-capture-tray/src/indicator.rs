use crate::{
    Update,
    status::{self, Display, Reading, Signal},
};
use anyhow::Result;
use std::sync::mpsc::SyncSender;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuItem, PredefinedMenuItem},
};

pub struct Indicator {
    tray: TrayIcon,
    title: MenuItem,
    runs: MenuItem,
    time: MenuItem,
    url: String,
    last: Option<u64>,
    shown: Display,
    refresh: SyncSender<()>,
}

impl Indicator {
    pub fn new(port: u16, refresh: SyncSender<()>) -> Result<Self> {
        let shown = status::display(Reading::Connecting, &mut None);
        let title = MenuItem::new(heading(&shown), false, None);
        let runs = MenuItem::new(&shown.runs, false, None);
        let time = MenuItem::new(&shown.time, false, None);
        let menu = Menu::with_items(&[
            &title,
            &runs,
            &time,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("open", "Open Run", true, None),
            &MenuItem::with_id("refresh", "Check now", true, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("exit", "Quit tray", true, None),
        ])?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(heading(&shown))
            .with_icon(icon(shown.signal)?)
            .build()?;
        Ok(Self {
            tray,
            title,
            runs,
            time,
            url: format!("{}/#/run", status::base(port)),
            last: None,
            shown,
            refresh,
        })
    }

    pub fn update(&mut self, update: Update) -> Result<bool> {
        match update {
            Update::Status(reading) => {
                let view = status::display(reading, &mut self.last);
                if view != self.shown {
                    let label = heading(&view);
                    self.title.set_text(&label);
                    self.runs.set_text(&view.runs);
                    self.time.set_text(&view.time);
                    self.tray.set_tooltip(Some(label))?;
                    if view.signal != self.shown.signal {
                        self.tray.set_icon(Some(icon(view.signal)?))?;
                    }
                    self.shown = view;
                }
            }
            Update::Menu(event) => match event.id.as_ref() {
                "exit" => return Ok(false),
                "refresh" => {
                    let _ = self.refresh.try_send(());
                }
                "open" if open::that_detached(&self.url).is_err() => {
                    self.title.set_text(&self.url);
                }
                _ => (),
            },
        }
        Ok(true)
    }
}

fn heading(display: &Display) -> String {
    format!("PSF Capture · {}", display.title)
}

/// A four-point star with a status dot. Text in the menu carries every
/// distinction as well, including pending and completed pauses.
fn icon(status: Signal) -> Result<Icon> {
    let dot = match status {
        Signal::Unknown => [163, 160, 150, 255],
        Signal::Idle => [245, 237, 217, 255],
        Signal::Working => [125, 215, 162, 255],
        Signal::Held => [255, 186, 87, 255],
        Signal::Warning => [255, 107, 90, 255],
    };
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for y in 0i32..32 {
        for x in 0i32..32 {
            let r = (x - 24).pow(2) + (y - 24).pow(2);
            let (u, v) = ((x - 14).abs(), (y - 14).abs());
            let color = if r <= 36 {
                dot
            } else if r <= 60 {
                [30, 29, 25, 255]
            } else if (u + 2) * (v + 2) <= 30 {
                [255, 207, 128, 255]
            } else if u * u + v * v <= 196 {
                [30, 29, 25, 255]
            } else {
                [0; 4]
            };
            rgba.extend(color);
        }
    }
    Ok(Icon::from_rgba(rgba, 32, 32)?)
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "requires an interactive Windows desktop"]
fn windows_indicator_updates_refreshes_and_quits() {
    use capture_types::{Activity, RecoveryPhase};
    use tray_icon::menu::MenuEvent;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let mut tray = Indicator::new(7340, tx).unwrap();
    assert_eq!(tray.url, "http://127.0.0.1:7340/#/run");
    let act = Activity {
        recovery: Some(RecoveryPhase::Review),
        paused: 1,
        ..Default::default()
    };
    assert!(tray.update(Update::Status(Reading::Online(act))).unwrap());
    assert!(tray.title.text().contains("Review restart"));
    assert_eq!(tray.runs.text(), "1 paused");
    let event = |name: &str| Update::Menu(MenuEvent { id: name.into() });
    for _ in 0..2 {
        assert!(tray.update(event("refresh")).unwrap());
    }
    assert_eq!(rx.try_iter().count(), 1);
    assert!(tray.update(Update::Status(Reading::Offline)).unwrap());
    assert!(tray.title.text().contains("Offline"));
    assert!(!tray.update(event("exit")).unwrap());
}
