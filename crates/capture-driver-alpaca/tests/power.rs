//! Real HTTP against an isolated mixed-output ASCOM Switch.
use axum::{
    Json, Router,
    extract::{Form, Path, Query, State},
    http::StatusCode,
    routing::get,
};
use capture_device::{DeviceError, Driver, Interrupt};
use capture_types::{AlpacaAddress, DeviceCommand, DeviceState, PowerOutput, PowerState};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Default)]
enum Fault {
    #[default]
    None,
    Busy,
    Renamed,
    ChangedDevice,
    ChangedType,
    ReadOnly,
    Sensor,
    NoChange,
    LostReply,
    Timeout,
    BadCount,
}

#[derive(Default)]
struct Sim {
    v: u32,
    connected: bool,
    enabled: bool,
    writes: Vec<bool>,
    fault: Fault,
}

type Shared = Arc<Mutex<Sim>>;

async fn read(
    State(state): State<Shared>,
    Path(key): Path<String>,
    Query(args): Query<HashMap<String, String>>,
) -> Json<Value> {
    let s = state.lock().unwrap();
    let id = args
        .get("Id")
        .map(|i| i.parse::<usize>().unwrap())
        .unwrap_or(999);
    let value = match key.as_str() {
        "interfaceversion" => json!(s.v),
        "connected" => json!(s.connected),
        "connecting" if s.v == 3 => json!(false),
        "name" if matches!(s.fault, Fault::ChangedDevice) => json!("Different box"),
        "name" => json!("Pier"),
        "maxswitch" if matches!(s.fault, Fault::BadCount) => json!(500),
        "maxswitch" => json!(4),
        "getswitchname" if id == 1 && matches!(s.fault, Fault::Renamed) => json!("Mount"),
        "getswitchname" => json!(["Read only", "Fan", "Heat", "Supply (V)"][id]),
        "canwrite" if matches!(s.fault, Fault::ReadOnly) => json!(false),
        "canwrite" => json!(id == 1 || id == 2),
        "minswitchvalue" => json!([0, -1, 0, 0][id]),
        "maxswitchvalue" => json!([1, 1, 100, 16][id]),
        "switchstep" if id == 1 && matches!(s.fault, Fault::ChangedType) => json!(1),
        "switchstep" => json!([1., 2., 0.5, 0.1][id]),
        "canasync" if s.v == 3 && id == 1 => json!(true),
        "statechangecomplete" if s.v == 3 && id == 1 => json!(!matches!(s.fault, Fault::Busy)),
        "getswitch" if id == 0 => json!(true),
        "getswitch" if id == 1 => json!(s.enabled),
        "getswitchvalue" if id == 3 && matches!(s.fault, Fault::Sensor) => {
            return Json(json!({"ErrorNumber":123,"ErrorMessage":"Sensor offline"}));
        }
        "getswitchvalue" => json!([0., 0., 25., 12.6][id]),
        _ => panic!("Unexpected read {key} {args:?}"),
    };
    Json(json!({"Value":value}))
}

async fn write(
    State(state): State<Shared>,
    Path(key): Path<String>,
    Form(args): Form<HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    let fault = {
        let mut s = state.lock().unwrap();
        match key.as_str() {
            "connect" if s.v == 3 => s.connected = true,
            "disconnect" if s.v == 3 => s.connected = false,
            "connected" if s.v == 2 => s.connected = args["Connected"] == "true",
            "setswitch" if s.connected => {
                assert_eq!(args["Id"], "1");
                let value = args["State"].parse::<bool>().unwrap();
                s.writes.push(value);
                if !matches!(s.fault, Fault::NoChange) {
                    s.enabled = value;
                }
                if matches!(s.fault, Fault::LostReply) {
                    return Err(StatusCode::BAD_GATEWAY);
                }
            }
            _ => panic!("Unexpected write {key}"),
        }
        s.fault
    };
    if key == "setswitch" && matches!(fault, Fault::Timeout) {
        tokio::time::sleep(std::time::Duration::from_secs(9)).await;
    }
    Ok(Json(json!({})))
}

fn snapshot(driver: &mut dyn Driver) -> PowerState {
    let DeviceState::Switch(state) = driver.state().unwrap() else {
        panic!()
    };
    state
}

fn change(driver: &mut dyn Driver) -> DeviceCommand {
    let s = snapshot(driver);
    let c = &s.channels[1];
    DeviceCommand::Power {
        id: c.id,
        name: c.name.clone(),
        enabled: !c.enabled.unwrap(),
        revision: c.revision.clone().unwrap(),
    }
}

fn approvals() -> Vec<PowerOutput> {
    ["Read only", "Fan", "Heat", "Supply (V)"]
        .into_iter()
        .zip(0..)
        .map(|(name, id)| PowerOutput {
            device: "Pier".into(),
            id,
            name: name.into(),
        })
        .collect()
}

async fn serve(v: u32, test: impl FnOnce(Shared, AlpacaAddress) + Send + 'static) {
    let state = Arc::new(Mutex::new(Sim {
        v,
        ..Sim::default()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = AlpacaAddress {
        address: listener.local_addr().unwrap().to_string(),
        number: 2,
    };
    let app = Router::new()
        .route("/api/v1/switch/2/{method}", get(read).put(write))
        .with_state(state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    tokio::task::spawn_blocking(move || test(state, address))
        .await
        .unwrap();
    task.abort();
}

#[tokio::test]
async fn approve_one_binary_channel_and_check_again_before_writing() {
    for v in [2, 3] {
        serve(v, move |sim, address| {
            let mut inspect = capture_driver_alpaca::power(&address, vec![]).unwrap();
            let mut power = capture_driver_alpaca::power(&address, approvals()).unwrap();
            let stop = Interrupt::default();
            let initial = snapshot(&mut inspect);
            assert!(initial.channels.iter().all(|c| c.revision.is_none()));
            assert_eq!(initial.channels[0].enabled, Some(true));
            assert_eq!(initial.channels[1].value, Some(-1.));
            assert_eq!(initial.channels[2].value, Some(25.));
            assert_eq!(initial.channels[3].value, Some(12.6));
            inspect.close();
            let allowed = snapshot(&mut power);
            assert_eq!(
                allowed
                    .channels
                    .iter()
                    .filter(|c| c.revision.is_some())
                    .count(),
                1
            );
            let on = change(&mut power);
            assert_eq!(on, change(&mut power));
            power.command(&on, &stop).unwrap();
            assert_eq!(snapshot(&mut power).channels[1].value, Some(1.));
            let off = change(&mut power);
            power.command(&off, &stop).unwrap();
            snapshot(&mut power);
            assert!(power.command(&on, &stop).is_err());
            for fault in [
                Fault::Renamed,
                Fault::ReadOnly,
                Fault::ChangedDevice,
                Fault::ChangedType,
                Fault::BadCount,
                Fault::Busy,
            ] {
                if v == 2 && matches!(fault, Fault::Busy) {
                    continue;
                }
                let on = change(&mut power);
                sim.lock().unwrap().fault = fault;
                assert!(power.command(&on, &stop).is_err());
                sim.lock().unwrap().fault = Fault::None;
            }
            let on = change(&mut power);
            sim.lock().unwrap().enabled = true;
            assert!(power.command(&on, &stop).is_err());
            let off = change(&mut power);
            sim.lock().unwrap().connected = false;
            assert!(power.command(&off, &stop).is_err());
            snapshot(&mut power);
            assert!(power.command(&off, &stop).is_err());
            sim.lock().unwrap().fault = Fault::Sensor;
            let state = snapshot(&mut power);
            assert!(state.channels[3].value.is_none());
            assert_eq!(state.channels[1].enabled, Some(true));
            power.close();
            assert_eq!(sim.lock().unwrap().writes, [true, false]);
        })
        .await;
    }
}

#[tokio::test]
async fn mismatched_readback_lost_reply_and_timeout_do_not_replay_a_write() {
    serve(3, |sim, address| {
        let mut power = capture_driver_alpaca::power(&address, approvals()).unwrap();
        for fault in [Fault::NoChange, Fault::LostReply, Fault::Timeout] {
            let command = change(&mut power);
            sim.lock().unwrap().fault = fault;
            let result = power.command(&command, &Interrupt::default());
            assert!(
                matches!(result, Err(DeviceError::Uncertain(_))),
                "{result:?}"
            );
            snapshot(&mut power);
            assert!(power.command(&command, &Interrupt::default()).is_err());
        }
        power.close();
        assert_eq!(sim.lock().unwrap().writes, [true, true, false]);
    })
    .await;
}
