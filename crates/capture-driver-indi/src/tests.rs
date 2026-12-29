use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use capture_device::{Sensor, Shot};
use capture_types::{ImageType, Readout, Region};
use flate2::{Compression, write::ZlibEncoder};
use seiza_fits::{
    HeaderValue as Value, ImagePart, ImageSamples, WriteHeaderCard as Card, write_images_to,
};
use std::{
    io::{BufReader, Write},
    sync::atomic::AtomicBool,
};
use wire::{Message, Parser};

fn fits() -> Vec<u8> {
    let mut data = vec![];
    write_images_to(
        &mut data,
        &[ImagePart {
            name: None,
            width: 3,
            height: 2,
            samples: ImageSamples::U16 {
                samples: &[4, 5, 65535, 1, 2, 3],
                planes: 1,
            },
            headers: &[
                Card::new("ROWORDER", Value::String("BOTTOM-UP".into())),
                Card::new("BAYERPAT", Value::String("RGGB".into())),
                Card::new("XBAYROFF", Value::Integer(1)),
                Card::new("EXPTIME", Value::Float(1.25)),
                Card::new("CCD-TEMP", Value::Float(-12.5)),
            ],
        }],
    )
    .unwrap();
    data
}
fn shot() -> Shot {
    Shot {
        seconds: 1.25,
        sequence: 1,
        started_at_ms: 1000,
        image_type: ImageType::Light,
        sensor: Sensor {
            readout: Some(Readout {
                bin: 1,
                readout_mode: 0,
                region: Region {
                    x: 1,
                    y: 0,
                    width: 3,
                    height: 2,
                },
            }),
            ..Default::default()
        },
    }
}

fn blob(format: &str, data: &[u8], size: usize) -> String {
    let text = STANDARD.encode(data);
    let wrapped = text
        .as_bytes()
        .chunks(57)
        .map(|s| std::str::from_utf8(s).unwrap())
        .collect::<Vec<_>>()
        .join("\r\n   ");
    format!(
        r#"<setBLOBVector device='A &amp; B' name='CCD1' state='Ok'>
        <oneBLOB name="CCD1" size="{size}" format="{format}">{wrapped}</oneBLOB>
    </setBLOBVector>"#
    )
}
fn zip(data: &[u8]) -> Vec<u8> {
    let mut z = ZlibEncoder::new(vec![], Compression::default());
    z.write_all(data).unwrap();
    z.finish().unwrap()
}

#[test]
fn full_precision_seiza_fits_across_arbitrary_packet_boundaries() {
    let fits = fits();
    for (format, raw) in [(".fits", fits.clone()), (".fits.z", zip(&fits))] {
        let data = blob(format, &raw, fits.len());
        let stream = format!(
            "{}{}{}{}<delProperty device='A &amp; B'/>",
            data.replace("A &amp; B", "other"),
            data.replace("CCD1", "CCD2"),
            data,
            data
        );
        for size in [1, 3, 64, 131072] {
            let mut reader = Parser::new(BufReader::with_capacity(size, stream.as_bytes()));
            let armed = AtomicBool::new(true);
            let mut next = || reader.next(Some("A & B"), &armed).unwrap();
            assert!(matches!(next(), Message::Vector { .. }));
            let Message::Image { bytes, .. } = next() else {
                panic!()
            };
            assert_eq!(bytes, fits);
            let frame = image::decode(&bytes, shot()).unwrap();
            assert_eq!(&*frame.pixels, &[1, 2, 3, 4, 5, 65535]);
            assert_eq!(frame.sensor.bayer, Some("GRBG"));
            assert_eq!(frame.sensor.temperature_c, Some(-12.5));
            assert!(matches!(next(), Message::Vector { .. }));
            assert!(matches!(next(), Message::Delete { .. }));
        }
    }
}
#[test]
fn malformed_and_stale_images_are_never_delivered() {
    let raw = fits();
    let n = raw.len();
    for bad in [
        blob(".fits", &raw, n + 1),
        blob(".fits", &raw, n - 1),
        blob(".fits", &raw, wire::MAX_FITS + 1),
        blob(".fits.z", &zip(&raw), n - 1),
        blob(".fits.z", &raw, n),
        blob(".xisf", &raw, n),
        blob(".fits", &raw, n).replace("U0lN", "!!"),
        "<setTextVector name='x' device='A &amp; B'>".to_owned()
            + &" ".repeat(300000)
            + "</setTextVector>",
        "<!DOCTYPE arbitrary>".to_owned(),
    ] {
        assert!(
            Parser::new(bad.as_bytes())
                .next(Some("A & B"), &AtomicBool::new(true))
                .is_err()
        );
    }
    let alert = blob(".fits", &raw, n).replace("state='Ok'", "state='Alert'");
    assert!(
        matches!(Parser::new(alert.as_bytes()).next(Some("A & B"),&AtomicBool::new(true)).unwrap(),
        Message::Vector{property,..} if property.alert())
    );
    let mut wrong = shot();
    wrong.seconds = 20.;
    assert!(image::decode(&raw, wrong).is_err());
    let mut wrong = shot();
    wrong.sensor.readout.as_mut().unwrap().region.width = 4;
    assert!(image::decode(&raw, wrong).is_err());
    assert!(image::decode(&raw[..2884], shot()).is_err());
}
#[test]
fn xml_names_round_trip_without_creating_extra_elements() {
    let name = "A & B <double> 'camera'";
    let xml = wire::update(name, "Number", "SET", &[("field", "2 < 3 & 4".into())])
        .replace("newNumberVector", "setNumberVector");
    let Message::Vector { property, .. } = Parser::new(xml.as_bytes())
        .next(Some(name), &AtomicBool::new(false))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(property.device, name);
    assert_eq!(property.value("field"), Some("2 < 3 & 4"));
    assert_eq!(property.items.len(), 1);
    assert!(wire::properties(Some(name), None).contains("A &amp; B"));
}
