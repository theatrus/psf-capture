//! A loopback PHD2 fixture. It accepts the two imaging requests only.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use capture_guide::recording::{record, replay};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::thread;
use std::time::Duration;

struct Peer(BufReader<TcpStream>);

impl Peer {
    fn send(&mut self, message: Value) {
        write!(self.0.get_mut(), "{message}\r\n").unwrap()
    }
    fn next(&mut self, method: &str) -> u64 {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], method);
        if method == "get_star_image" {
            assert_eq!(request["params"], json!([63]));
        }
        request["id"].as_u64().unwrap()
    }
    fn step(&mut self, frame: u32) {
        self.send(json!({"Event":"GuideStep","Frame":frame,"StarMass":350000.,
            "SNR":42.5,"HFD":3.1,"dx":0.25,"dy":-0.25,"Time":frame*2}));
    }
    fn crop(&mut self, id: u64, frame: u32, x: f64) {
        let packed: Vec<_> = pixels().iter().flat_map(|p| p.to_ne_bytes()).collect();
        self.send(
            json!({"id":id,"result":{"frame":frame,"width":63,"height":63,
            "star_pos":[x,30.75],"pixels":STANDARD.encode(packed)}}),
        );
    }
}

fn peer(f: impl FnOnce(Peer) + Send + 'static) -> (u16, thread::JoinHandle<()>) {
    let listen = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listen.local_addr().unwrap().port();
    let join = thread::spawn(move || {
        let (stream, _) = listen.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut peer = Peer(BufReader::new(stream));
        peer.send(json!({"Event":"Version","PHDVersion":"local fixture","MsgVersion":1}));
        peer.send(json!({"Event":"AppState","State":"Guiding"}));
        f(peer)
    });
    (port, join)
}

fn pixels() -> Vec<u16> {
    (0..63 * 63)
        .map(|i| {
            let r = (i % 63) as f64 - 31.25;
            let d = (i / 63) as f64 - 30.75;
            500 + (i * 7 % 13) as u16 + (30_000. * (-(r * r + d * d) / 4.).exp()) as u16
        })
        .collect()
}

fn report(dir: &Path) -> Value {
    serde_json::to_value(replay(dir, 0.25).unwrap()).unwrap()
}

#[test]
fn interleaved_star_steps_keep_their_own_images_and_detect_a_changed_reference() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("run");
    let (port, server) = peer(|mut p| {
        p.step(10);
        let id = p.next("get_star_image");
        p.step(11);
        p.crop(id, 10, 31.25);
        let id = p.next("get_star_image");
        p.crop(id, 11, 31.95);
    });
    assert!(record(&folder, port, 2, 10, None).unwrap().complete());
    server.join().unwrap();
    assert!(record(&folder, port, 1, 1, None).is_err());
    let result = report(&folder);
    assert_eq!(result["matched"], 1, "{result}");
    assert_eq!(result["different"], 1);
    assert_eq!(result["frames"][0]["frame"], 10);
    let measured = &result["frames"][0]["measurement"];
    assert!(measured["centroid_error_px"].as_f64().unwrap() < 0.1);
    assert!(measured["measured_offset_px"].is_null());
    for key in ["star_mass_delta", "snr_delta", "hfd_delta_px"] {
        assert!(measured[key].is_number());
    }
    assert!(!replay(&folder, 0.25).unwrap().matches());
    assert!(replay(&folder, 1.).unwrap().matches());
    let old = std::fs::read(folder.join("frame-0001.fits")).unwrap();
    std::fs::write(folder.join("frame-0002.fits"), old).unwrap();
    assert_eq!(report(&folder)["unavailable"], 1);
    std::fs::write(folder.join("frame-0001.fits"), b"damaged").unwrap();
    assert_eq!(report(&folder)["unavailable"], 2);
}

#[test]
fn late_reply_and_stopped_run_never_claim_the_wrong_star() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("late");
    let (port, server) = peer(|mut p| {
        p.step(81);
        let id = p.next("get_star_image");
        p.crop(id, 82, 31.25);
        p.step(82);
        let id = p.next("get_star_image");
        p.crop(id, 82, 31.25);
        p.send(json!({"Event":"GuidingStopped"}));
    });
    assert!(!record(&folder, port, 3, 10, None).unwrap().complete());
    server.join().unwrap();
    let result = report(&folder);
    assert_eq!(result["matched"], 1);
    assert_eq!(result["unavailable"], 2);
    assert!(
        result["frames"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("82")
    );
    assert!(result["frames"][2]["frame"].is_null());
    assert!(!folder.join("frame-0001.fits").exists());
}

fn write_phd(path: &Path, shifted: bool) {
    use seiza_fits::{HeaderValue, ImagePart, ImageSamples, WriteHeaderCard, write_images_to};
    let mut data = vec![500; 256 * 160];
    let crop = pixels();
    for (y, row) in crop.as_chunks::<63>().0.iter().enumerate() {
        let pixel = (50 + y) * 256 + 105;
        data[pixel..pixel + 63].copy_from_slice(row);
    }
    if shifted {
        data[50 * 256 + 105] += 1;
    }
    let headers = [
        WriteHeaderCard::new("PHDLOCKX", HeaderValue::Float(136.)),
        WriteHeaderCard::new("PHDLOCKY", HeaderValue::Float(81.)),
    ];
    let part = ImagePart {
        name: None,
        width: 256,
        height: 160,
        headers: &headers,
        samples: ImageSamples::U16 {
            samples: &data,
            planes: 1,
        },
    };
    write_images_to(&mut std::fs::File::create_new(path).unwrap(), &[part]).unwrap();
}

#[test]
fn a_full_image_must_contain_the_same_pixels_in_a_new_file_in_the_selected_folder() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("full");
    let phd = root.path().join("phd");
    std::fs::create_dir(&phd).unwrap();
    let files = phd.clone();
    let old = files.join("save_image_existing.fit");
    write_phd(&old, false);
    let (port, server) = peer(move |mut p| {
        for frame in 1..=4 {
            p.step(frame);
            let id = p.next("get_star_image");
            p.crop(id, frame, 31.25);
            let id = p.next("save_image");
            let name = format!("save_image_{frame}.fit");
            let path = match frame {
                3 => old.clone(),
                4 => files.parent().unwrap().join(name),
                _ => files.join(name),
            };
            if frame != 3 {
                write_phd(&path, frame == 2);
            }
            p.send(json!({"id":id,"result":{"filename":path}}));
        }
    });
    let recorded = record(&folder, port, 4, 10, Some(&phd)).unwrap();
    server.join().unwrap();
    assert!(!recorded.complete());
    let result = report(&folder);
    assert_eq!(result["matched"], 1, "{result}");
    assert_eq!(result["unavailable"], 3);
    let measured = &result["frames"][0]["measurement"];
    assert_eq!(measured["reference"], json!([136.25, 80.75]));
    assert!(measured["offset_error_px"].as_f64().unwrap() < 0.1);
    assert!(
        result["frames"][1]["reason"]
            .as_str()
            .unwrap()
            .contains("does not contain")
    );
    for i in [2, 3] {
        assert!(
            result["frames"][i]["reason"]
                .as_str()
                .unwrap()
                .contains("new PHD2 file")
        );
    }
    assert!(phd.join("save_image_1.fit").is_file());
    assert!(root.path().join("save_image_4.fit").is_file());
}

#[test]
fn invalid_pixels_and_missing_stars_are_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("missing");
    let (port, server) = peer(|mut p| {
        p.step(3);
        let id = p.next("get_star_image");
        p.send(json!({"id":id,"result":{"width":63,"height":63,"frame":3,"star_pos":[31,31],"pixels":"AA=="}}));
        p.step(4);
        let id = p.next("get_star_image");
        p.send(json!({"id":id,"error":{"code":2,"message":"no star selected"}}));
    });
    assert!(!record(&folder, port, 2, 10, None).unwrap().complete());
    server.join().unwrap();
    let result = report(&folder);
    assert_eq!(result["unavailable"], 2);
    assert_eq!(result["matched"], 0);
    assert!(
        result["frames"][1]["reason"]
            .as_str()
            .unwrap()
            .contains("no star")
    );
    assert!(replay(&folder, f64::NAN).is_err());
}

#[test]
fn an_unanswered_image_request_reaches_the_recording_deadline() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("timeout");
    let (port, server) = peer(|mut p| {
        p.step(1);
        p.next("get_star_image");
        // Keep the socket open with a partial response. The recorder
        // must stop without needing the end of this line.
        p.0.get_mut().write_all(b"{").unwrap();
        let _ = p.0.read_line(&mut String::new());
    });
    let started = std::time::Instant::now();
    let result = record(&folder, port, 2, 1, None).unwrap();
    server.join().unwrap();
    assert!(!result.complete());
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(report(&folder)["unavailable"], 2);
    assert!(record(&folder, port, 1001, 10, None).is_err());
}
