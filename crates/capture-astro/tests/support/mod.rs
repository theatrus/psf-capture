//! A synthetic moving object that stays above the horizon at 40° north.
//! For offline tests only. The source label identifies the simulation.

pub fn moving(first: u64) -> Vec<u8> {
    use std::fmt::Write;
    let mut result = String::from(
        "Target body name: Test Rock (TEST) {source: simulation}
Center body name: Earth (399) {source: simulation}
Center-site name: (user defined site below)
Step-size       : 1 minutes
Center geodetic : 285.0, 40.0, 0.0 {E-lon(deg),Lat(deg),Alt(km)}
Atmos refraction: NO (AIRLESS)
RA format       : DEG
Time format     : JD
Asteroid physical parameters
Date_________JDUT, , , R.A.___(ICRF), DEC____(ICRF),  R.A.__(a-app), DEC___(a-app),
$$SOE
",
    );
    for i in 0..=32 {
        let at = first + i * 60_000;
        let jd = 2_440_587.5 + at as f64 / 86_400_000.;
        let ra = 160. + i as f64 * 0.01;
        let (hours, dec) = capture_astro::apparent((ra, 77.), at);
        writeln!(
            result,
            "{jd:.9}, , , {ra:.9}, 77, {:.9}, {dec:.9},",
            hours * 15.
        )
        .unwrap();
    }
    result.push_str("$$EOE\n");
    serde_json::to_vec(&serde_json::json!({
        "signature":{"source":"NASA/JPL Horizons API","version":"1.2"},
        "result": result,
    }))
    .unwrap()
}
