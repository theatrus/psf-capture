# Moving targets

## Fetch

Enter the observing site in degrees, north and east positive. Include
the height in metres if known. The command sends the site, object and UTC
interval to [NASA/JPL Horizons](https://ssd-api.jpl.nasa.gov/doc/horizons.html).
Use the same `--data-dir` as the daemon.

```sh
psf-capture ephemeris Mars --site 40,-75
psf-capture ephemeris Ceres --site 40,-75 --elevation-m 100
psf-capture ephemeris 1P --kind comet --site 40,-75
psf-capture ephemeris "1999 AN10" --kind designation --site 40,-75
```

The default is 24 hours from the current UTC minute. Use `--hours` for
1 to 48 hours or `--at 2027-01-05T12:00:00Z` to prepare ahead. A number
selects a minor planet. Use a planet's name to select its centre. Check the
returned name and designation. Use a designation if a name is ambiguous.
The command makes one request and does not retry. Follow
[JPL's usage rules](https://ssd-api.jpl.nasa.gov/doc/index.php) and run
one lookup at a time.

## Capture

1. In **Run**, turn on **Centre target**. For a single check, use **Mount**.
2. Type the name or designation. Choose a result and check **Sample** and
   **Valid** in UTC. Only current tables for this site's latitude and
   longitude appear. The rig has no independent height readback.
3. Set **Exposure** and **Tolerance** for the plate solve. Check the clock,
   position, horizon, pier limits and equipment. Start the run.

**Refresh** searches local files again. Fetch a new table before the old
one expires, select the new result and update the saved sequence. An active
run never switches tables. The first altitude crossing or table expiry
limits the run. An earlier stop time or dawn still wins.

The mount tracks at the sidereal rate. Capture recentres between lights
when the object moves beyond the set tolerance. Keep exposures short
enough for the expected motion. The solver needs a star field around
the target. Capture neither guides on a comet nor changes tracking rates.

## Checks

- Each file in `ephemerides/` holds a complete Horizons observer
  response. It includes the site. Keep the data folder private and
  trusted. The filename includes the end time and a SHA-256 digest to
  detect changed bytes. This digest does not authenticate the publisher.
- The API and MCP return a `motion` value for a moving target. Keep it
  with the exact name, RA and Dec. The server verifies the selection
  before looking up a new position. Manually entered positions are fixed.
- The parser accepts Horizons 1.2, a geodetic Earth observer, airless
  apparent and astrometric ICRF positions in degrees, and one-minute
  samples in UTC Julian days. It rejects gaps and motion over 120 arcseconds
  per minute. See the [Horizons manual](https://ssd.jpl.nasa.gov/horizons/manual.html).
- Interpolation uses unit vectors. The SOFA apparent position must agree
  with the second Horizons coordinate pair to within one arcsecond at
  each lookup. This checks consistent coordinate frames. It cannot
  establish the accuracy of a small body's orbit.
- The mount and target paths are checked separately. Each correction
  keeps its preceding plate offset. Stop and Cancel use the usual device
  claims. A light must still fit when it reaches the camera. Seiza writes
  the J2000 target position for the shutter midpoint to `OBJCTRA` and
  `OBJCTDEC`. A camera timestamp outside the table leaves those cards out.

## Reference cases

The reduced JSON fixtures under `crates/capture-astro/src/ephemeris` retain
the observer header fields and seven one-minute rows from the public JPL
responses. All sites are examples. Times below are UTC.

| Object | Horizons command | Start | Latitude, longitude, height |
| --- | --- | --- | --- |
| Mars | `499` | 2026-11-08 00:00 | 35°, 0°, 0 m |
| Ceres | `1;` | 2026-12-01 05:00 | 32°, −105°, 2000 m |
| Halley | `DES=1P;CAP;NOFRAG` | 2027-01-05 12:00 | 41°, −65°, 0 m |

The telescope tests use a separate synthetic circumpolar field. They
exercise the simulated rig only.
