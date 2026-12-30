//! The camera takes the same path as a network device. The simulator
//! never leaves loopback and the abort is synchronized with StartExposure.
use axum::{
    Json, Router,
    extract::{Form, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use capture_device::{DeviceError, Driver, Interrupt};
use capture_types::{
    AlpacaAddress, DeviceCommand, DeviceState, ExposureSettings, ImageType, Region,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

struct Sim {
    props: Value,
    pending: bool,
    modern: bool,
    json: bool,
    lose_start: bool,
    starts: usize,
    aborts: usize,
    interrupt: Option<Interrupt>,
}
type Shared = Arc<Mutex<Sim>>;

async fn read(
    State(shared): State<Shared>,
    Path(property): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut s = shared.lock().unwrap();
    if property == "imagearray" {
        assert_eq!(headers["accept"], "application/imagebytes");
        assert_eq!(s.props["camerastate"], 0);
        if s.json {
            return Json(json!({"Value":[[1,3],[2,4]]})).into_response();
        }
        let (w, h) = (
            s.props["numx"].as_u64().unwrap() as u32,
            s.props["numy"].as_u64().unwrap() as u32,
        );
        let bytes: Vec<_> = [1, 0, 1, 1, 44, 2, 8, 2, w, h, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .chain((0..w * h).flat_map(|i| ((i / h + 10 * (i % h)) as u16).to_le_bytes()))
            .collect();
        return (
            [("content-type", "application/imagebytes; version=1")],
            bytes,
        )
            .into_response();
    }
    let value = match property.as_str() {
        "interfaceversion" => json!(if s.modern { 4 } else { 3 }),
        "connecting" => {
            let before = s.pending;
            s.pending = false;
            s.props["connected"] = json!(true);
            json!(before)
        }
        "imageready" => json!(s.props["camerastate"] == 0),
        key if s.props.get(key).is_some() => s.props[key].clone(),
        _ => return Json(json!({"ErrorNumber":1024,"ErrorMessage":"Unsupported"})).into_response(),
    };
    Json(json!({"Value":value})).into_response()
}

async fn write(
    State(shared): State<Shared>,
    Path(method): Path<String>,
    Form(params): Form<HashMap<String, String>>,
) -> Response {
    let mut s = shared.lock().unwrap();
    assert!(params.contains_key("ClientTransactionID"));
    match method.as_str() {
        "connected" if !s.modern => s.props["connected"] = json!(params["Connected"] == "true"),
        "connect" if s.modern => s.pending = true,
        "disconnect" if s.modern => s.props["connected"] = json!(false),
        "startexposure" => {
            s.starts += 1;
            let light = params["Light"] == "true";
            if let Some(stop) = s.interrupt.take() {
                assert!(light);
                s.props["camerastate"] = json!(2);
                stop.raise();
            }
            if s.lose_start {
                s.props["camerastate"] = json!(2);
                return StatusCode::GATEWAY_TIMEOUT.into_response();
            }
            s.props["lastexposureduration"] = json!(params["Duration"].parse::<f64>().unwrap());
        }
        "abortexposure" => {
            s.aborts += 1;
            s.props["camerastate"] = json!(0);
        }
        "cooleron" => s.props["cooleron"] = json!(params["CoolerOn"] == "true"),
        key => {
            let name = match key {
                "numx" => "NumX",
                "numy" => "NumY",
                "startx" => "StartX",
                "starty" => "StartY",
                "binx" => "BinX",
                "biny" => "BinY",
                "gain" => "Gain",
                "setccdtemperature" => "SetCCDTemperature",
                other => panic!("Unexpected write {other}"),
            };
            s.props[key] = json!(params[name].parse::<i32>().unwrap());
        }
    }
    Json(json!({"ErrorNumber":0})).into_response()
}

#[tokio::test]
async fn cameras_abort_recover_and_keep_only_a_complete_frame() {
    for modern in [false, true] {
        let shared = Arc::new(Mutex::new(Sim {
            modern,
            pending: false,
            json: false,
            lose_start: false,
            starts: 0,
            aborts: 0,
            interrupt: None,
            props: json!({
                "name":"Test camera","connected":false,"camerastate":0,"canabortexposure":true,
                "cameraxsize":8,"cameraysize":6,"sensortype":2,"bayeroffsetx":0,"bayeroffsety":0,
                "gain":5,"gainmin":1,"gainmax":50,"pixelsizex":3.6,
                "maxbinx":2,"maxbiny":2,"binx":1,"biny":1,"numx":8,"numy":6,"startx":0,"starty":0,
                "cansetccdtemperature":true,"cangetcoolerpower":true,"cooleron":false,"coolerpower":57.6,
                "ccdtemperature":-0.4,"setccdtemperature":0
            }),
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = AlpacaAddress {
            address: listener.local_addr().unwrap().to_string(),
            number: 1,
        };
        let router = Router::new()
            .route("/api/v1/camera/1/{property}", get(read).put(write))
            .with_state(shared.clone());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        tokio::task::spawn_blocking(move || {
            let mut camera = capture_driver_alpaca::camera("Camera".into(), &address).unwrap();
            let idle = Interrupt::default();
            if modern {
                assert!(matches!(camera.state(), Err(DeviceError::Lost(_))));
            }
            let DeviceState::Camera(state) = camera.state().unwrap() else {
                panic!()
            };
            assert!(state.offset.is_none());
            assert_eq!(state.modes.bins, [1, 2]);
            assert_eq!(state.can_abort, Some(true));
            assert_eq!(state.busy, Some(false));
            assert_eq!(state.cooler.unwrap().power_percent, Some(58));
            camera
                .command(&DeviceCommand::Cool { target_c: -10 }, &idle)
                .unwrap();
            camera.command(&DeviceCommand::CoolerOff {}, &idle).unwrap();
            let crop = DeviceCommand::Expose {
                seconds: 0.1,
                image_type: ImageType::Light,
                object: None,
                save: false,
                settings: Some(ExposureSettings {
                    gain: Some(24),
                    bin: Some(2),
                    region: Some(Region {
                        x: 1,
                        y: 0,
                        width: 3,
                        height: 2,
                    }),
                    ..Default::default()
                }),
            };
            camera.command(&crop, &idle).unwrap();
            let first = camera.frame().unwrap();
            assert_eq!(&*first.pixels, &[0, 1, 2, 10, 11, 12]);
            assert_eq!(first.sensor.gain, Some(24));
            assert_eq!(first.sensor.bayer, None);
            assert_eq!(shared.lock().unwrap().props["gain"], 5);

            let stop = Interrupt::default();
            shared.lock().unwrap().interrupt = Some(stop.clone());
            assert!(matches!(
                camera.command(&DeviceCommand::look(60.), &stop),
                Err(DeviceError::Aborted(_))
            ));
            camera.command(&DeviceCommand::Abort {}, &idle).unwrap();
            assert_eq!(shared.lock().unwrap().aborts, 1);
            assert_eq!(camera.frame().unwrap().summary.sequence, 1);
            camera.command(&DeviceCommand::look(0.1), &idle).unwrap();
            let second = camera.frame().unwrap();
            assert_eq!(
                (second.width, second.height, second.sensor.bayer),
                (8, 6, Some("RGGB"))
            );
            assert_eq!(second.pixels[47], 57);
            assert_eq!(second.summary.sequence, 2);
            for frame in [&first, &second] {
                verify_fits(frame);
            }

            shared.lock().unwrap().json = true;
            let e = camera
                .command(&DeviceCommand::look(0.1), &idle)
                .unwrap_err();
            assert!(e.to_string().contains("ImageBytes"));
            assert_eq!(camera.frame().unwrap().summary.sequence, 2);
            shared.lock().unwrap().lose_start = true;
            assert!(matches!(
                camera.command(&DeviceCommand::look(0.1), &idle),
                Err(DeviceError::Uncertain(_))
            ));
            assert!(camera.command(&DeviceCommand::look(0.1), &idle).is_err());
            assert_eq!(shared.lock().unwrap().starts, 5);
            camera.command(&DeviceCommand::Abort {}, &idle).unwrap();
            assert_eq!(shared.lock().unwrap().aborts, 2);
            // The previous daemon disappeared without disconnecting.
            shared.lock().unwrap().props["camerastate"] = json!(2);
            let DeviceState::Camera(busy) = camera.state().unwrap() else {
                panic!()
            };
            assert_eq!(busy.busy, Some(true));
            camera.close();
            assert_eq!(shared.lock().unwrap().aborts, 2);
            let mut next = capture_driver_alpaca::camera("Camera".into(), &address).unwrap();
            if modern && matches!(next.state(), Err(DeviceError::Lost(_))) {
                assert_eq!(shared.lock().unwrap().aborts, 2);
            }
            let DeviceState::Camera(busy) = next.state().unwrap() else {
                panic!()
            };
            assert_eq!(busy.busy, Some(true));
            assert_eq!(busy.model, state.model);
            next.command(&DeviceCommand::Abort {}, &idle).unwrap();
            let DeviceState::Camera(idle_again) = next.state().unwrap() else {
                panic!()
            };
            assert_eq!(idle_again.busy, Some(false));
            assert_eq!(shared.lock().unwrap().aborts, 3);
            assert_eq!(shared.lock().unwrap().starts, 5);
            next.close();
            assert_eq!(shared.lock().unwrap().props["connected"], false);
        })
        .await
        .unwrap();
        task.abort();
    }
}

fn verify_fits(frame: &capture_device::Frame) {
    use capture_device::images::{Exposure, Images};
    use capture_imaging::ImageFolder;
    let dir = tempfile::tempdir().unwrap();
    let folder = ImageFolder::open(dir.path(), 0).unwrap();
    let saved = folder
        .save(&Exposure {
            camera: &capture_types::DeviceId::new("main-camera"),
            frame,
            before: &[],
            after: &[],
            folder: None,
            object: None,
        })
        .unwrap();
    let image = seiza_image_io::read_astronomy(&dir.path().join(&saved.file))
        .unwrap()
        .image;
    assert_eq!(
        image.header_f64("GAIN"),
        frame.sensor.gain.map(|x| x as f64)
    );
    assert_eq!(
        image.header_f64("XBINNING"),
        Some(f64::from(frame.sensor.readout.unwrap().bin))
    );
    assert_eq!(
        image.header_str("BAYERPAT").map(str::trim),
        frame.sensor.bayer
    );
    let seiza_fits::Pixels::U16(pixels) = image.pixels else {
        panic!("lost ADU precision")
    };
    assert_eq!(&pixels[..], &*frame.pixels);
    let loaded = folder.load(&saved, 42).unwrap();
    assert_eq!(loaded.pixels, frame.pixels);
    assert_eq!(loaded.sensor.readout, frame.sensor.readout);
}
