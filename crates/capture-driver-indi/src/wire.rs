//! [INDI messages](https://docs.indilib.org/protocol/) are a stream of
//! XML elements, not a document. A small bound applies to each element
//! except for the text of a single, explicitly requested FITS BLOB.
use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use flate2::bufread::ZlibDecoder;
use quick_xml::{
    Reader, XmlVersion,
    escape::{escape, unescape},
    events::{BytesStart, Event},
};
use std::io::{self, BufRead, BufReader, Read, Take};
use std::sync::atomic::{AtomicBool, Ordering};

const VECTOR_BYTES: u64 = 256 * 1024;
pub const MAX_FITS: usize = 512 * 1024 * 1024;

pub fn properties(device: Option<&str>, name: Option<&str>) -> String {
    let field = |key: &str, n: Option<&str>| {
        n.map(|v| format!(" {key}='{}'", escape(v)))
            .unwrap_or_default()
    };
    format!(
        "<getProperties version='1.7'{}{}/>\n",
        field("device", device),
        field("name", name)
    )
}

pub fn blobs(device: &str, enable: bool) -> String {
    let mode = if enable { "Also" } else { "Never" };
    format!(
        "<enableBLOB device='{}' name='CCD1'>{mode}</enableBLOB>\n",
        escape(device)
    )
}

pub fn update(device: &str, kind: &str, property: &str, fields: &[(&str, String)]) -> String {
    let body: String = fields
        .iter()
        .map(|(name, value)| {
            format!(
                "<one{kind} name='{}'>{}</one{kind}>",
                escape(*name),
                escape(value.as_str())
            )
        })
        .collect();
    format!(
        "<new{kind}Vector device='{}' name='{}'>{body}</new{kind}Vector>\n",
        escape(device),
        escape(property)
    )
}

#[derive(Default, Debug, Clone)]
pub struct Item {
    pub name: String,
    pub value: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
}
#[derive(Default, Debug)]
pub struct Vector {
    pub device: String,
    pub name: String,
    pub state: String,
    pub permission: String,
    pub message: String,
    pub kind: String,
    pub items: Vec<Item>,
    pub revision: u64,
    pub received_ms: u64,
}

impl Vector {
    pub fn get(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|v| v.name == key)
    }
    pub fn value(&self, key: &str) -> Option<&str> {
        self.get(key).map(|v| v.value.as_str())
    }
    pub fn number(&self, key: &str) -> Option<f64> {
        self.value(key)?
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
    }
    pub fn writable(&self) -> bool {
        matches!(self.permission.as_str(), "rw" | "wo")
    }
    pub fn busy(&self) -> bool {
        self.state == "Busy"
    }
    pub fn alert(&self) -> bool {
        self.state == "Alert"
    }
    pub fn merge(&mut self, patch: Self) {
        self.received_ms = patch.received_ms;
        self.state = patch.state;
        self.message = patch.message;
        self.revision = patch.revision;
        for new in patch.items {
            if let Some(old) = self.items.iter_mut().find(|e| e.name == new.name) {
                old.value = new.value;
                old.min = new.min.or(old.min);
                old.max = new.max.or(old.max);
            }
        }
    }
}

#[derive(Debug)]
pub enum Message {
    Vector { definition: bool, property: Vector },
    Delete { device: String, name: String },
    Image { device: String, bytes: Vec<u8> },
    Notice(String),
}

fn bad(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}
fn attr(tag: &BytesStart<'_>, key: &str) -> io::Result<String> {
    for attr in tag.attributes() {
        let attr = attr.map_err(bad)?;
        if attr.key.0 == key {
            return Ok(attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(bad)?
                .into_owned());
        }
    }
    Ok(String::new())
}

/// Feed whitespace-free base64 directly into the decoder, leaving the
/// closing tag for the XML parser. Never buffer the full encoded frame.
struct Text<R>(R);
impl<R: BufRead> Read for Text<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let buf = self.0.fill_buf()?;
            if buf.is_empty() {
                return Err(bad("Short INDI BLOB"));
            }
            let (mut used, mut written) = (0, 0);
            for &b in buf {
                if b == b'<' || written == out.len() {
                    break;
                }
                used += 1;
                if !b.is_ascii_whitespace() {
                    out[written] = b;
                    written += 1;
                }
            }
            self.0.consume(used);
            if written > 0 || used == 0 {
                return Ok(written);
            }
        }
    }
}

fn blob(src: impl BufRead, format: &str, n: usize, accept: bool) -> io::Result<Option<Vec<u8>>> {
    let mut text = Text(src);
    if !accept || n == 0 {
        io::copy(&mut text, &mut io::sink())?;
        return Ok(None);
    }
    if !(2880..=MAX_FITS).contains(&n) {
        return Err(bad("Invalid INDI BLOB size"));
    }
    let decoded = DecoderReader::new(text, &STANDARD);
    let mut bytes = Vec::with_capacity(n.min(1024 * 1024));
    match format.to_ascii_lowercase().as_str() {
        ".fits" | ".fit" => {
            decoded.take(n as u64 + 1).read_to_end(&mut bytes)?;
        }
        ".fits.z" | ".fit.z" => {
            let mut zip = ZlibDecoder::new(BufReader::new(decoded));
            zip.by_ref().take(n as u64 + 1).read_to_end(&mut bytes)?;
            if zip.into_inner().read(&mut [0])? != 0 {
                return Err(bad("Excess compressed BLOB data"));
            }
        }
        _ => return Err(bad("Set INDI transfer format to FITS")),
    }
    if bytes.len() != n {
        return Err(bad("INDI BLOB size mismatch"));
    }
    Ok(Some(bytes))
}

pub struct Parser<R: BufRead> {
    reader: Reader<Take<R>>,
    buf: Vec<u8>,
}
impl<R: BufRead> Parser<R> {
    pub fn new(input: R) -> Self {
        let mut reader = Reader::from_reader(input.take(VECTOR_BYTES));
        reader.config_mut().expand_empty_elements = true;
        Self {
            reader,
            buf: Vec::new(),
        }
    }

    pub fn next(&mut self, wanted: Option<&str>, armed: &AtomicBool) -> io::Result<Message> {
        loop {
            self.reader.get_mut().set_limit(VECTOR_BYTES);
            let mut root = None;
            let mut item = None;
            let mut image = None;
            let mut definition = false;
            let mut deletion = false;
            let mut notice = false;
            loop {
                self.buf.clear();
                let event = self.reader.read_event_into(&mut self.buf).map_err(bad)?;
                match event {
                    Event::Start(t) if root.is_none() => {
                        let tag = t.name().0;
                        deletion = tag == "delProperty";
                        notice = tag == "message";
                        definition = tag.starts_with("def");
                        let kind = tag
                            .strip_prefix("def")
                            .or_else(|| tag.strip_prefix("set"))
                            .and_then(|s| s.strip_suffix("Vector"))
                            .unwrap_or_default();
                        root = Some(Vector {
                            device: attr(&t, "device")?,
                            name: attr(&t, "name")?,
                            state: attr(&t, "state")?,
                            permission: attr(&t, "perm")?,
                            message: attr(&t, "message")?,
                            kind: kind.into(),
                            ..Default::default()
                        });
                    }
                    Event::Start(t) if item.is_none() => {
                        let prop = root.as_ref().unwrap();
                        let name = attr(&t, "name")?;
                        if t.name().0 == "oneBLOB" {
                            let n = attr(&t, "size")?.parse::<usize>().map_err(bad)?;
                            if n > MAX_FITS {
                                return Err(bad("Oversized INDI BLOB"));
                            }
                            let accept = !definition
                                && !prop.alert()
                                && prop.kind == "BLOB"
                                && prop.name == "CCD1"
                                && name == "CCD1"
                                && Some(prop.device.as_str()) == wanted
                                && n != 0
                                && armed.swap(false, Ordering::AcqRel);
                            let remaining = self.reader.get_ref().limit();
                            self.reader.get_mut().set_limit(2 * n as u64 + 64 * 1024);
                            if let Some(bytes) =
                                blob(self.reader.stream(), &attr(&t, "format")?, n, accept)?
                            {
                                image = Some(bytes);
                            }
                            self.reader.get_mut().set_limit(remaining);
                        }
                        item = Some(Item {
                            name,
                            value: String::new(),
                            min: attr(&t, "min")?.parse().ok(),
                            max: attr(&t, "max")?.parse().ok(),
                        });
                    }
                    Event::Text(t) => {
                        if let Some(i) = &mut item {
                            i.value.push_str(t.as_ref());
                        }
                    }
                    Event::CData(t) => {
                        if let Some(i) = &mut item {
                            i.value.push_str(t.as_ref());
                        }
                    }
                    Event::GeneralRef(t) => {
                        if let Some(i) = &mut item {
                            i.value
                                .push_str(&unescape(&format!("&{};", t.as_ref())).map_err(bad)?);
                        }
                    }
                    Event::End(_) => {
                        let Some(p) = root.as_mut() else {
                            return Err(bad("Unexpected INDI closing tag"));
                        };
                        if let Some(mut i) = item.take() {
                            i.value = i.value.trim().to_string();
                            if p.items.len() >= 1024 || i.name.len() > 200 {
                                return Err(bad("Too many INDI elements"));
                            }
                            p.items.push(i);
                            continue;
                        }
                        let mut property = root.take().unwrap();
                        property.received_ms = capture_device::frame::now_ms();
                        let Vector {
                            device, name, kind, ..
                        } = &property;
                        if wanted.is_some_and(|w| w != device)
                            || device.is_empty()
                            || device.len() > 200
                            || name.len() > 200
                        {
                            break;
                        }
                        if notice && !property.message.is_empty() {
                            return Ok(Message::Notice(
                                property.message.chars().take(256).collect(),
                            ));
                        }
                        if deletion {
                            return Ok(Message::Delete {
                                device: property.device,
                                name: property.name,
                            });
                        }
                        if let Some(bytes) = image {
                            return Ok(Message::Image {
                                device: property.device,
                                bytes,
                            });
                        }
                        if !name.is_empty()
                            && matches!(kind.as_str(), "Switch" | "Number" | "Text" | "BLOB")
                        {
                            return Ok(Message::Vector {
                                definition,
                                property,
                            });
                        }
                        break;
                    }
                    Event::Eof => return Err(bad("INDI connection ended or message too large")),
                    Event::Comment(_) | Event::Decl(_) | Event::PI(_) => {}
                    _ => return Err(bad("Invalid INDI element")),
                }
            }
        }
    }
}
