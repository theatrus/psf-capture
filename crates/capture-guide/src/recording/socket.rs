//! The only outbound methods are get_star_image and save_image.
//! An intervening event may precede a reply on the same line stream.

use super::{MAX_FRAMES, Pixels, SIDE, files};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_LINE: usize = 64 * 1024;

pub(super) struct Source {
    socket: BufReader<TcpStream>,
    deadline: Instant,
    id: u64,
    pending: VecDeque<Value>,
    ended: bool,
}

#[derive(Deserialize)]
struct Crop {
    frame: u32,
    width: usize,
    height: usize,
    star_pos: [f64; 2],
    pixels: String,
}

impl Crop {
    fn decode(self, expected: u32) -> Result<Pixels> {
        ensure!(
            self.frame == expected,
            "PHD2 returned frame {} for step {expected}",
            self.frame
        );
        ensure!(
            (1..=SIDE).contains(&self.width) && (1..=SIDE).contains(&self.height),
            "Invalid star crop size"
        );
        let [x, y] = self.star_pos;
        ensure!(
            x >= 0. && y >= 0. && x < self.width as f64 && y < self.height as f64,
            "Star outside crop"
        );
        let bytes = STANDARD
            .decode(self.pixels)
            .context("Invalid star pixels")?;
        ensure!(
            bytes.len() == 2 * self.width * self.height,
            "Truncated star crop"
        );
        // PHD2 sends its local unsigned-short buffer. The only peer is
        // on the same computer.
        let data = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_ne_bytes)
            .collect();
        Ok(Pixels {
            width: self.width,
            height: self.height,
            data,
            star: self.star_pos,
            lock: None,
        })
    }
}

impl Source {
    pub(super) fn connect(port: u16, deadline: Instant) -> Result<(Self, String)> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(5));
        let stream =
            TcpStream::connect_timeout(&address, timeout).context("Connect to local PHD2")?;
        let mut source = Self {
            socket: BufReader::new(stream),
            deadline,
            id: 0,
            pending: VecDeque::new(),
            ended: false,
        };
        let hello = source.read()?;
        ensure!(hello["Event"] == "Version", "Expected a PHD2 greeting");
        let version = hello["PHDVersion"]
            .as_str()
            .context("Missing PHD2 version")?
            .to_owned();
        Ok((source, version))
    }

    fn remaining(&self) -> Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "Recording timed out");
        Ok(left)
    }

    fn read(&mut self) -> Result<Value> {
        let mut line = Vec::new();
        loop {
            self.socket
                .get_ref()
                .set_read_timeout(Some(self.remaining()?))?;
            let part = self
                .socket
                .fill_buf()
                .context("Read PHD2 event before timeout")?;
            ensure!(!part.is_empty(), "PHD2 disconnected");
            let end = part.iter().position(|b| *b == b'\n');
            let size = end.map_or(part.len(), |i| i + 1);
            ensure!(line.len() + size <= MAX_LINE, "PHD2 message too large");
            line.extend_from_slice(&part[..size]);
            self.socket.consume(size);
            if end.is_some() {
                return serde_json::from_slice(&line).context("Invalid PHD2 event");
            }
        }
    }

    pub(super) fn next(&mut self) -> Result<Value> {
        self.remaining()?;
        if let Some(event) = self.pending.pop_front() {
            return Ok(event);
        }
        ensure!(!self.ended, "Guiding stopped");
        loop {
            let event = self.read()?;
            match event["Event"].as_str() {
                Some("GuideStep") => return Ok(event),
                Some("GuidingStopped" | "LoopingExposuresStopped") => bail!("Guiding stopped"),
                _ => {}
            }
        }
    }

    fn request(&mut self, mut query: Value) -> Result<Value> {
        ensure!(!self.ended, "Guiding stopped");
        self.id += 1;
        query["id"] = json!(self.id);
        self.socket
            .get_ref()
            .set_write_timeout(Some(self.remaining()?.min(Duration::from_secs(5))))?;
        write!(self.socket.get_mut(), "{query}\r\n")?;
        loop {
            let reply = self.read()?;
            if reply["id"] == self.id {
                if let Some(error) = reply.get("error").filter(|e| !e.is_null()) {
                    bail!(
                        "PHD2: {}",
                        error["message"].as_str().unwrap_or("Request refused")
                    );
                }
                return reply.get("result").cloned().context("Missing PHD2 result");
            }
            match reply["Event"].as_str() {
                Some("GuideStep") => {
                    ensure!(
                        self.pending.len() < MAX_FRAMES,
                        "Too many pending guide steps"
                    );
                    self.pending.push_back(reply);
                }
                Some("GuidingStopped" | "LoopingExposuresStopped") => {
                    self.ended = true;
                    bail!("Guiding stopped");
                }
                _ => {}
            }
        }
    }

    pub(super) fn image(&mut self, frame: u32, full: Option<&Path>) -> Result<Pixels> {
        let reply = self.request(json!({"method":"get_star_image","params":[SIDE]}))?;
        let crop = serde_json::from_value::<Crop>(reply)
            .context("Invalid star image")?
            .decode(frame)?;
        let Some(dir) = full else { return Ok(crop) };
        let before = files::existing(dir)?;
        let reply = self.request(json!({"method":"save_image"}))?;
        let name = reply["filename"]
            .as_str()
            .context("Missing PHD2 image path")?;
        files::full(dir, &before, Path::new(name), crop)
    }
}
