//! An optional local indicator. This process neither starts nor owns the
//! daemon. Exiting, closing the browser or logging out leaves it alone.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod indicator;
mod status;

use anyhow::Result;
use clap::Parser;
use indicator::Indicator;
use status::{POLL, Probe, Reading};
use std::{
    sync::{Arc, mpsc},
    thread,
};
use tray_icon::menu::MenuEvent;

#[derive(Parser)]
#[command(version, about)]
struct Options {
    /// Local console port on 127.0.0.1.
    #[arg(long, default_value_t = 7340, value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,
    /// Print one reading and exit without adding a tray icon.
    #[arg(long)]
    check: bool,
}

fn main() -> Result<()> {
    let options = Options::parse();
    let probe = Probe::new(options.port)?;
    if options.check {
        let result = probe.poll();
        let display = status::display(result, &mut None);
        println!("{}\n{}\n{}", display.title, display.runs, display.time);
        anyhow::ensure!(matches!(result, Reading::Online(_)), "{}", display.title);
        return Ok(());
    }
    run(probe, options.port)
}

enum Update {
    Status(Reading),
    Menu(MenuEvent),
}

/// Keep HTTP off the desktop event loop. Coalesce manual refreshes and
/// never let overlapping requests bring an old status back to the menu.
fn monitor(
    probe: Probe,
    post: impl Fn(Update) -> bool + Sync + Send + 'static,
) -> mpsc::SyncSender<()> {
    let post = Arc::new(post);
    let send = post.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        send(Update::Menu(event));
    })));
    let (request, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        while post(Update::Status(probe.poll())) {
            if matches!(
                rx.recv_timeout(POLL),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                break;
            }
        }
    });
    request
}

#[cfg(any(windows, target_os = "macos"))]
fn run(probe: Probe, port: u16) -> Result<()> {
    use tao::{
        event::{Event, StartCause},
        event_loop::{ControlFlow, EventLoopBuilder},
        platform::run_return::EventLoopExtRunReturn,
    };
    let mut events = EventLoopBuilder::<Update>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        events.set_activation_policy(ActivationPolicy::Accessory);
        events.set_dock_visibility(false);
    }
    let proxy = events.create_proxy();
    let mut start = Some((probe, proxy));
    let mut indicator = None;
    let mut result = Ok(());
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                // AppKit needs the main loop running before creating an item.
                if let Some((probe, proxy)) = start.take() {
                    let refresh = monitor(probe, move |update| proxy.send_event(update).is_ok());
                    match Indicator::new(port, refresh) {
                        Ok(menu) => indicator = Some(menu),
                        Err(error) => {
                            result = Err(error);
                            *flow = ControlFlow::Exit;
                        }
                    }
                }
            }
            Event::UserEvent(update) => {
                if let Some(menu) = &mut indicator {
                    match menu.update(update) {
                        Ok(true) => (),
                        Ok(false) => *flow = ControlFlow::Exit,
                        Err(error) => {
                            result = Err(error);
                            *flow = ControlFlow::Exit;
                        }
                    }
                }
            }
            _ => (),
        }
    });
    MenuEvent::set_event_handler(None);
    result
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run(probe: Probe, port: u16) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let refresh = monitor(probe, move |event| tx.send(event).is_ok());
    let mut indicator = Indicator::new(port, refresh)?;
    for update in rx {
        if !indicator.update(update)? {
            break;
        }
    }
    MenuEvent::set_event_handler(None);
    Ok(())
}
