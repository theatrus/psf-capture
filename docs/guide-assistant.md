# Guiding Assistant

Measure drift without corrections. The camera uses its selected guide
dark or defect map. No test frame counts toward the lights.

1. **Pause** any active run or Guard plan. Stop loops on the rig.
2. In **Guiding**, set the camera, seconds and scale. Start guiding to
   calibrate. Check both axes and the star, then **Stop guiding**.
3. Open **Guiding Assistant**. Set **Sample** to 120 seconds or more for
   suggested settings. A short check takes at least 15 seconds.
4. Choose **Measure drift** to watch a single star with no pulses.
   To measure Dec travel too, check that the mount can move in both
   directions and select **Test backlash** before choosing **Start test**.
   Only this last step enables movement.
5. Check drift per minute, fast RMS, SNR, and estimated polar error.
   A short sample has no polar estimate in the console. A large trend
   can mean tracking, flexure or alignment needs attention. Compare
   readings from the same sky position and exposure.
6. Check the Dec plot and uncertainty before acting on a backlash
   measurement. Inconclusive travel has no compensation suggestion.
   The assistant leaves all guide settings unchanged.
7. Start guiding and check framing before **Resume**. A cancelled or
   interrupted test can leave the star away from its original position.

**Cancel test** ends sampling and prevents the next pulse. A pulse already
sent can take up to three seconds to finish. **Stop** remains available for
emergency stops. Loss of a star, camera or tracking ends the measurement.
An assistant needs a usable calibration on the current pier side. A missing
or suspect one ends the test before any pulse. During a test the rig
reserves the guide output, rotator and cameras on that mount. New runs,
Step and Resume wait for release.

## Results and API

The live report appears on Guiding. Run links to it during the test.
Open **Guide test** in **Journal** to review a past check. The journal
retains the measurements, uncertainty and
recommendation in the `guiding_finished` record. Stop or a failure
leaves `complete` false. An unexpected daemon restart never restarts
the test.

`POST /api/v1/guiding/assistant` starts a measurement. Set `settings`
as for guiding, including the scale. `duration_seconds` accepts 15–1800
and must cover at least five exposures. `backlash` defaults to false.
`GET /api/v1/guiding` returns `assistant` and the current stage.
`POST /api/v1/guiding/stop` cancels it. MCP has `guide_assistant`,
`stop_guiding` and the same report through the guiding activity.

The optional Dec test uses Tomoshibi's north clearing, north and south
measurements, trial correction and return steps. Capture checks tracking,
side, guide speed and cancellation between pulses. Motion is limited to 96
pulse commands, 90 seconds of combined pulse time and 240 seconds for
the motion phase. An uncertain command is never repeated.

## Simulator

The calibration browser test uses the simulated mount's actual pulse
timing. Set `PSF_TEST_BACKLASH=1` when running that test to include a
120-second sample, Dec pulse sequence and report. This does not require
a catalog. The simulated results exercise the software and cannot tell
you the backlash of your mount.
