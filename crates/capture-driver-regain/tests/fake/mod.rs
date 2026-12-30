//! regain's simulated iOptron behind a TCP port, as a mount with Wi-Fi is.
//! It outlives whoever connects to it, and its cable can be pulled.

use regain_ioptron::simulation::{self, Simulation};
use regain_mount::lx200::{Exchange, Reply};
use regain_mount::sim::SimMount;
use regain_mount::{Site, local_sidereal_time};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Inside {
    simulation: Simulation,
    plugged: bool,
    refuse_time: bool,
    client: Option<TcpStream>,
}

#[derive(Clone)]
pub struct FakeMount {
    inside: Arc<Mutex<Inside>>,
    pub address: SocketAddr,
}

/// What the driver expects back, as the protocol has it.
fn reply(command: &str) -> Reply {
    match command.trim_start_matches(':').trim_end_matches('#') {
        "MountInfo" => Reply::Count(4),
        "FW1" | "GLS" | "GEP" | "AG" => Reply::Hash,
        c if c.starts_with('Z') => Reply::None,
        _ => Reply::Byte,
    }
}

impl FakeMount {
    /// A mount of `code` at `site`, where the sky stands as it does now.
    pub fn listen(address: &str, code: &str, site: Site) -> std::io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default().as_secs_f64();
        let mut simulation = simulation::new();
        let sidereal = local_sidereal_time(now, site.longitude);
        simulation.mount = SimMount::new(site, sidereal, Instant::now());
        simulation.mount.slew_rate = 30.0;
        simulation.code = code.into();
        let fake = Self {
            address: listener.local_addr()?,
            inside: Arc::new(Mutex::new(Inside {
                simulation,
                plugged: true,
                refuse_time: false,
                client: None,
            })),
        };
        let this = fake.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let this = this.clone();
                std::thread::spawn(move || this.serve(stream));
            }
        });
        Ok(fake)
    }

    fn lock(&self) -> MutexGuard<'_, Inside> {
        self.inside.lock().unwrap()
    }

    /// The mount itself, however it is connected.
    #[allow(dead_code)]
    pub fn mount<T>(&self, look: impl FnOnce(&mut SimMount) -> T) -> T {
        let mount = &mut self.lock().simulation.mount;
        mount.update(Instant::now());
        look(mount)
    }

    /// Takes the commands it has been sent so far.
    #[allow(dead_code)]
    pub fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().simulation.log)
    }

    /// Pulls the cable, or puts it back in.
    #[allow(dead_code)]
    pub fn plug(&self, plugged: bool) {
        let mut inside = self.lock();
        inside.plugged = plugged;
        if let Some(client) = inside.client.take().filter(|_| !plugged) {
            let _ = client.shutdown(Shutdown::Both);
        }
    }

    #[allow(dead_code)]
    pub fn refuse_time(&self, refuse: bool) {
        self.lock().refuse_time = refuse;
    }

    fn serve(&self, mut stream: TcpStream) {
        {
            let mut inside = self.lock();
            if !inside.plugged {
                return;
            }
            inside.client = stream.try_clone().ok();
        }
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let mut command = String::new();
        let mut byte = [0];
        while stream.read_exact(&mut byte).is_ok() {
            command.push(char::from(byte[0]));
            if byte[0] != b'#' {
                continue;
            }
            let shape = reply(&command);
            let answer = self.lock().simulation.exchange(&command, shape);
            // a real one says nothing to what it does not know
            let mut answer = answer.unwrap_or_default();
            if command.starts_with(":SUT") && self.lock().refuse_time {
                answer = "0".to_owned();
            }
            if shape == Reply::Hash {
                answer.push('#');
            }
            if stream.write_all(answer.as_bytes()).is_err() {
                return;
            }
            command.clear();
        }
    }
}
