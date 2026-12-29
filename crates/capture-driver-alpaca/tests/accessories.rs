//! A lost motion reply is followed by readback, never an automatic retry.
use axum::{
    Json, Router,
    extract::{Form, Path, State},
    http::StatusCode,
    routing::get,
};
use capture_device::{DeviceError, Driver, Interrupt};
use capture_types::{AlpacaAddress, DeviceCommand, DeviceState};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Sim {
    focus: i32,
    slot: i32,
    moving: bool,
    unreachable: bool,
    lose: bool,
    lie: bool,
    writes: Vec<(String, i32)>,
}
type Shared = Arc<Mutex<Sim>>;

async fn get_state(
    State(shared): State<Shared>,
    Path((kind, key)): Path<(String, String)>,
) -> Result<Json<Value>, StatusCode> {
    let s = shared.lock().unwrap();
    if s.unreachable {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let value = match key.as_str() {
        "connected" | "absolute" => json!(true),
        "maxstep" => json!(5000),
        "maxincrement" => json!(1000),
        "ismoving" => json!(s.moving),
        "temperature" => json!(5.1),
        "tempcomp" => json!(false),
        "position" if kind == "focuser" => json!(s.focus),
        "position" if kind == "filterwheel" => json!(if s.moving { -1 } else { s.slot }),
        "names" => json!(["L", "R", "G"]),
        _ => panic!("unexpected {kind} {key}"),
    };
    Ok(Json(json!({"Value":value})))
}
async fn write(
    State(shared): State<Shared>,
    Path((kind, key)): Path<(String, String)>,
    Form(params): Form<HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    let mut s = shared.lock().unwrap();
    let n = params["Position"].parse::<i32>().unwrap();
    s.writes.push((kind.clone(), n));
    match (kind.as_str(), key.as_str()) {
        ("focuser", "move") if !s.lie => s.focus = n,
        ("filterwheel", "position") if !s.lie => s.slot = n,
        _ if s.lie => {}
        _ => panic!("unexpected {kind} {key}"),
    }
    if s.lose {
        s.unreachable = true;
        s.moving = true;
        s.lose = false;
        return Err(StatusCode::BAD_GATEWAY);
    }
    Ok(Json(json!({})))
}

#[tokio::test]
async fn accessories_block_while_unreachable_or_moving_and_verify_the_result() {
    let shared = Arc::new(Mutex::new(Sim::default()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = AlpacaAddress {
        address: listener.local_addr().unwrap().to_string(),
        number: 1,
    };
    let router = Router::new()
        .route("/api/v1/{kind}/1/{key}", get(get_state).put(write))
        .with_state(shared.clone());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    tokio::task::spawn_blocking(move || {
        let stop = Interrupt::default();
        let focus = capture_driver_alpaca::focuser(&address).unwrap();
        let wheel = capture_driver_alpaca::wheel(&address, vec![]).unwrap();
        for (mut driver, first, second) in [
            (
                Box::new(focus) as Box<dyn Driver>,
                DeviceCommand::MoveFocuser { position: 100 },
                DeviceCommand::MoveFocuser { position: 104 },
            ),
            (
                Box::new(wheel),
                DeviceCommand::SelectFilter { slot: 1 },
                DeviceCommand::SelectFilter { slot: 2 },
            ),
        ] {
            *shared.lock().unwrap() = Sim {
                lose: true,
                ..Sim::default()
            };
            assert!(matches!(
                driver.command(&first, &stop),
                Err(DeviceError::Uncertain(_))
            ));
            assert!(driver.state().is_err());
            assert!(driver.command(&second, &stop).is_err());
            shared.lock().unwrap().unreachable = false;
            assert!(matches!(
                driver.command(&second, &stop),
                Err(DeviceError::Rejected(_))
            ));
            shared.lock().unwrap().moving = false;
            match driver.state().unwrap() {
                DeviceState::Focuser(f) => assert_eq!(f.position, 100),
                DeviceState::FilterWheel(w) => assert_eq!(w.current, Some(1)),
                _ => panic!(),
            }
            assert_eq!(shared.lock().unwrap().writes.len(), 1);
            shared.lock().unwrap().lie = true;
            assert!(matches!(
                driver.command(&second, &stop),
                Err(DeviceError::Failed(_))
            ));
            shared.lock().unwrap().lie = false;
            driver.command(&second, &stop).unwrap();
            assert_eq!(shared.lock().unwrap().writes.len(), 3);
        }
        let mut wheel = capture_driver_alpaca::wheel(&address, vec!["L".into()]).unwrap();
        assert!(wheel.state().is_err());
        let mut focus = capture_driver_alpaca::focuser(&address).unwrap();
        assert!(matches!(
            focus.command(&DeviceCommand::MoveFocuser { position: 2000 }, &stop),
            Err(DeviceError::Rejected(_))
        ));
    })
    .await
    .unwrap();
    task.abort();
}
