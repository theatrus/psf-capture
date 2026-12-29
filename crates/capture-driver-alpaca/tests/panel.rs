//! A loopback panel on both versions of the ASCOM interface.
use axum::{
    Json, Router,
    extract::{Form, Path, State},
    http::StatusCode,
    routing::get,
};
use capture_device::{DeviceError, Driver, Interrupt};
use capture_types::{AlpacaAddress, CoverPosition, DeviceCommand, DeviceState, LampState};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

struct Sim {
    v: u32,
    connected: bool,
    cover: u32,
    lamp: u32,
    brightness: u32,
    changes: u32,
    lose: bool,
    opens: u32,
    halts: u32,
}
type Shared = Arc<Mutex<Sim>>;

async fn read(State(state): State<Shared>, Path(key): Path<String>) -> Json<Value> {
    let mut s = state.lock().unwrap();
    let value = match key.as_str() {
        "interfaceversion" => json!(s.v),
        "connected" => json!(s.connected),
        "connecting" if s.v == 2 => json!(false),
        "coverstate" => json!(s.cover),
        "calibratorstate" => json!(s.lamp),
        "covermoving" if s.v == 2 && s.cover != 0 => json!(s.cover == 2),
        "calibratorchanging" if s.v == 2 && s.lamp != 0 => {
            let active = s.changes > 0;
            s.changes = s.changes.saturating_sub(1);
            json!(active)
        }
        "maxbrightness" if s.lamp != 0 => json!(256),
        "brightness" if s.lamp != 0 => json!(s.brightness),
        _ => panic!("Unexpected read {key}"),
    };
    Json(json!({"Value":value}))
}

async fn write(
    State(state): State<Shared>,
    Path(key): Path<String>,
    Form(args): Form<HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    let mut s = state.lock().unwrap();
    match key.as_str() {
        "connect" if s.v == 2 => s.connected = true,
        "disconnect" if s.v == 2 => s.connected = false,
        "connected" if s.v == 1 => s.connected = args["Connected"] == "true",
        "opencover" if s.connected && s.cover != 0 => {
            s.opens += 1;
            if s.lose {
                s.cover = 2;
                return Err(StatusCode::BAD_GATEWAY);
            }
            s.cover = 3
        }
        "closecover" if s.connected && s.cover != 0 => s.cover = 1,
        "haltcover" if s.connected && s.cover != 0 => {
            s.halts += 1;
            s.cover = 1
        }
        "calibratoron" if s.connected && s.lamp != 0 => {
            s.brightness = args["Brightness"].parse().unwrap();
            s.lamp = 3;
            s.changes = 2;
        }
        "calibratoroff" if s.connected && s.lamp != 0 => {
            s.brightness = 0;
            s.lamp = 1;
            s.changes = 0;
        }
        _ => panic!("Unexpected write {key}"),
    }
    Ok(Json(json!({})))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ready_only_after_settling_and_no_repeated_motion() {
    for v in [1, 2] {
        let state = Arc::new(Mutex::new(Sim {
            v,
            connected: false,
            cover: 3,
            lamp: 1,
            brightness: 0,
            changes: 0,
            lose: false,
            opens: 0,
            halts: 0,
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = AlpacaAddress {
            address: listener.local_addr().unwrap().to_string(),
            number: 2,
        };
        let app = Router::new()
            .route("/api/v1/covercalibrator/2/{method}", get(read).put(write))
            .with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut panel = capture_driver_alpaca::panel(&address).unwrap();
            let at = |p: &mut dyn Driver| {
                let DeviceState::CoverCalibrator(state) = p.state().unwrap() else {
                    panic!()
                };
                state
            };
            let stop = Interrupt::default();
            let on = DeviceCommand::Lamp { brightness: 120 };
            assert!(panel.command(&on, &stop).is_err());
            panel
                .command(&DeviceCommand::Cover { open: false }, &stop)
                .unwrap();
            assert!(
                panel
                    .command(&DeviceCommand::Lamp { brightness: 257 }, &stop)
                    .is_err()
            );
            panel.command(&on, &stop).unwrap();
            if v == 2 {
                assert_eq!(state.lock().unwrap().changes, 0);
            }
            assert!(at(&mut panel).lit());
            assert!(
                panel
                    .command(&DeviceCommand::Cover { open: true }, &stop)
                    .is_err()
            );
            panel.command(&DeviceCommand::Abort {}, &stop).unwrap();
            assert_eq!(at(&mut panel).lamp, LampState::Off);
            state.lock().unwrap().lose = true;
            let result = panel.command(&DeviceCommand::Cover { open: true }, &stop);
            assert!(
                matches!(result, Err(DeviceError::Uncertain(_))),
                "{result:?}"
            );
            assert_eq!(state.lock().unwrap().opens, 1);
            assert_eq!(state.lock().unwrap().halts, 1);
            state.lock().unwrap().cover = 0;
            assert_eq!(at(&mut panel).cover, CoverPosition::Absent);
            panel.command(&on, &stop).unwrap();
            panel
                .command(&DeviceCommand::Lamp { brightness: 0 }, &stop)
                .unwrap();
            {
                let mut s = state.lock().unwrap();
                s.cover = 1;
                s.lamp = 0;
            }
            assert!(panel.command(&on, &stop).is_err());
            assert!(at(&mut panel).dark());
            panel.close();
        })
        .await
        .unwrap();
        task.abort();
    }
}
