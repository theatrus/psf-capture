# Pointing survey

Measure where the camera points after a slew. Stay with the rig. The
survey takes unsaved frames and never syncs, unparks, writes a mount model
or slews back.

## Check the route

1. Configure the site, local horizon, mount limits, and Seiza star catalog.
   Check the mount's position and clearance. Pause any run and stop guiding.
2. Track a clear field on the side you want to measure. Keep at least
   21 minutes of hour angle from transit and more than 10° from the pole.
3. Open **Mount → Pointing survey**. Pick the camera and exposure
   (0.1–30 s). Select **Preview grid**. No equipment moves.
4. Check the numbered route. The columns show right ascension and the rows
   show declination. Each cell shows altitude. Select a field for exact
   coordinates or the reason for **Skip**.
5. Select **Start survey** within two minutes. Follow the image, current
   action and next action on **Run**. Use **Stop survey** on either page.
6. Inspect the result on **Mount**. **Export** saves the report as JSON.
   Check the scope before returning to target, restarting guiding or resuming.

Capture samples the nominal short route at intervals of at most one
degree on each axis. It checks the site's configured limits through the
normal device guard, plus a 15–88° altitude band and meridian clearance.
A reported pier side must match and stay unchanged. Driver interlocks
still apply. The controller selects the actual motor path. Check the
cables, counterweights, roof and pier yourself.

The Sun must remain below −6° at the site throughout the 30-minute
window. This observing cutoff uses the clock and site. It cannot detect
sunlight. A changed setup, stale position or invalidated route requires
another preview. Capture checks each slew again before dispatch. A move
that stops over 2′ short, a pier change, a solve over 2° from the target,
two consecutive misses or a timeout ends the survey. Stop interrupts the
active slew or exposure. After an interruption, check tracking and mount
position. Restarting Capture never restarts a survey.

## Read the report

- **Error** is the angular separation from the requested apparent position.
  Capture converts the Seiza J2000 solution to the exposure midpoint.
  Select a row for east or west and north or south components, star
  matches and plate residual.
- **RMS**, **Median**, **Worst** and **Mean offset** use only measured fields.
  A solve needs at least eight matches and a residual of at most two pixels.
  The report keeps exclusions and failed solves separate.
- **Cone estimate** and **Polar estimate** are diagnostics from one pier
  side. The fit requires six usable fields, errors no larger than 1° and
  a design matrix with a condition number below 200. A narrow grid can
  leave too little information to separate the terms.

The fit uses the [six equatorial terms described by Patrick Wallace](https://astro.caltech.edu/~srk/TP/Literature/Wallace_Telescope_Pointing.pdf#page=5).
Capture projects the hour-angle equation into the tangent plane. It
solves for two encoder zero points, optical collimation (CH), axis
non-perpendicularity, and two polar-axis terms (MA and ME) by least
squares. Cone is the magnitude of CH. Polar is the length of the MA, ME
vector. The displayed uncertainties use the fit residual variance and
the pseudoinverse, combining the two tilt uncertainties in quadrature.
Atmospheric refraction, flexure, drift and existing mount corrections
can affect these estimates. Use **Polar alignment** for knob directions.

## API

- `POST /api/v1/survey/check` with `{"camera":"main","seconds":2}`
  returns a single-use preview. A new preview replaces the previous one.
- `POST /api/v1/survey` with `{"action":"start","id":"<preview id>"}`
  starts the reviewed positions. Use `"stop"` with the same ID to interrupt.
- `GET /api/v1/survey` returns the latest started survey. The journal keeps
  the initial report, each measurement and the terminal result.
- MCP offers `preview_survey`, `pointing_survey` and `get_activity` with
  `survey`. Live updates use `pointing_survey`.

## Validation

The simulated iOptron starts at 6h sidereal time. The browser fixture
builds 12 synthetic fields with Seiza and measures the simulator's 180″
north error, drift and 6″ periodic motion. Rust tests exercise the 0h
wrap, a 45″ offset, partial results, missing solves, route changes and
stopping during a slew. A separate six-term test recovers injected 51″
collimation and 50″ polar error. Field verification remains in
[issue 32](https://github.com/theatrus/psf-capture/issues/32).
