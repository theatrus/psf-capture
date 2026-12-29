//! Loopback only. No discovery or real hardware in these tests.
use axum::{
    Json, Router,
    extract::{Form, Path, State},
    http::StatusCode,
    routing::get,
};
use capture_device::{DeviceError, Driver, Interrupt};
use capture_driver_alpaca::Rotator;
use capture_types::{AlpacaAddress, DeviceCommand, DeviceState, RotatorTravel};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Sim {
    version: u32,
    connected: bool,
    connecting: bool,
    moves: u32,
    at: f64,
    lose_reply: bool,
    lie: bool,
    moving: bool,
}
type Shared = Arc<Mutex<Sim>>;

async fn read(State(shared): State<Shared>, Path(method): Path<String>) -> Json<Value> {
    let mut s = shared.lock().unwrap();
    let value = match method.as_str() {
        "interfaceversion" => json!(s.version),
        "connected" => json!(s.connected),
        "connecting" => {
            let was = s.connecting;
            if was {
                s.connected = true;
                s.connecting = false;
            }
            json!(was)
        }
        "ismoving" => json!(s.moving),
        "mechanicalposition" if s.lie => {
            return Json(json!({"Value": 44, "ErrorNumber": 1031, "ErrorMessage":"Jam"}));
        }
        "mechanicalposition" => json!(s.at),
        _ => panic!("Unexpected read: {method}"),
    };
    Json(json!({"Value":value}))
}

async fn write(
    State(shared): State<Shared>,
    Path(method): Path<String>,
    Form(params): Form<HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    assert!(params.contains_key("ClientTransactionID"));
    let mut s = shared.lock().unwrap();
    match method.as_str() {
        "connect" if s.version == 4 => s.connecting = true,
        "disconnect" if s.version == 4 => s.connected = false,
        "connected" if s.version == 3 => s.connected = params["Connected"] == "true",
        "movemechanical" if s.connected => {
            s.moves += 1;
            s.at = params["Position"].parse().unwrap();
            if s.lose_reply {
                return Err(StatusCode::GATEWAY_TIMEOUT);
            }
        }
        "halt" => s.moving = false,
        _ => panic!("Unexpected command: {method}"),
    }
    Ok(Json(json!({"ErrorNumber":0})))
}

#[tokio::test]
async fn old_and_new_rotators_obey_limits_and_reconcile_a_missing_reply() {
    for version in [3, 4] {
        let shared = Arc::new(Mutex::new(Sim {
            version,
            ..Default::default()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = AlpacaAddress {
            address: listener.local_addr().unwrap().to_string(),
            number: 2,
        };
        let router = Router::new()
            .route("/api/v1/rotator/2/{method}", get(read).put(write))
            .with_state(shared.clone());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut driver = Rotator::new(
                &address,
                RotatorTravel {
                    min_degrees: 0.,
                    max_degrees: 180.,
                    reversed: false,
                },
            )
            .unwrap();
            let interrupt = Interrupt::default();
            if version == 4 {
                assert!(matches!(driver.state(), Err(DeviceError::Lost(_))))
            }
            assert!(matches!(driver.state(), Ok(DeviceState::Rotator(_))));
            let rotate = |degrees| DeviceCommand::Rotate { degrees };
            driver.command(&rotate(40.), &interrupt).unwrap();
            assert!(matches!(
                driver.command(&rotate(230.), &interrupt),
                Err(DeviceError::Rejected(_))
            ));
            shared.lock().unwrap().lose_reply = true;
            assert!(matches!(
                driver.command(&rotate(60.), &interrupt),
                Err(DeviceError::Uncertain(_))
            ));
            let DeviceState::Rotator(state) = driver.state().unwrap() else {
                panic!()
            };
            assert_eq!(state.degrees, 60.);
            assert_eq!(shared.lock().unwrap().moves, 2);
            shared.lock().unwrap().moving = true;
            assert!(matches!(
                driver.command(&rotate(70.), &interrupt),
                Err(DeviceError::Rejected(_))
            ));
            driver
                .command(&DeviceCommand::Abort {}, &interrupt)
                .unwrap();
            shared.lock().unwrap().lie = true;
            assert!(driver.state().unwrap_err().to_string().contains("Jam"));
            driver.close();
            assert!(!shared.lock().unwrap().connected);
        })
        .await
        .unwrap();
        task.abort();
    }
}
