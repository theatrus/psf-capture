//! A simulated iOptron CEM120-EC2 on a TCP port, to try the daemon on when
//! no mount is at hand:
//!
//! ```sh
//! cargo run -p capture-driver-regain --example fake-mount -- 127.0.0.1:8899 40,-75
//! psf-capture run --simulate --regain-mount ioptron --mount-tcp 127.0.0.1:8899 --site 40,-75
//! ```
//!
//! Type `pull` and `plug` to pull its cable and put it back, `power` to cut
//! its power for a moment, and `quit`.

#[path = "../tests/fake/mod.rs"]
mod fake;

use fake::FakeMount;
use regain_mount::Site;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let address = args.next().unwrap_or("127.0.0.1:8899".into());
    let site = args.next().unwrap_or("40,-75".into());
    let (latitude, longitude) = site.split_once(',').ok_or("The site is LAT,LON")?;
    let site = Site::new(latitude.parse()?, longitude.parse()?)?;
    let fake = FakeMount::listen(&address, "0122", site)?;
    println!("listening on {}", fake.address);
    for line in std::io::stdin().lines() {
        match line?.trim() {
            "pull" => fake.plug(false),
            "plug" => fake.plug(true),
            "power" => {
                fake.plug(false);
                fake.mount(|mount| mount.power_cycle(Instant::now()));
                fake.plug(true);
            }
            "quit" => return Ok(()),
            other => println!("not known: {other}"),
        }
        let at = fake.mount(|m| (m.position, m.tracking));
        println!("{at:?}, {} commands heard", fake.heard().len());
    }
    // without a terminal it serves until it is killed
    loop {
        std::thread::park();
    }
}
