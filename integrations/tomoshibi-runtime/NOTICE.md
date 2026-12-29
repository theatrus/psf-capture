# Notice

tomoshibi contains code ported to Rust from PHD2
(<https://github.com/OpenPHDGuiding/phd2>), read at commit 9174a18
(2026-11-16, version 2.6.14dev1). PHD2 is distributed under the BSD
3-Clause licence. Its licence texts are in `LICENSES/PHD2.txt`, unchanged.

Each ported file names the PHD2 file it came from and keeps that file's
copyright lines.

| tomoshibi file | PHD2 source | Copyright holders |
|---|---|---|
| `crates/tomoshibi/src/star.rs` | `src/star.cpp`, `src/star.h` | Craig Stark; Bret McKee |
| `crates/tomoshibi/src/stats.rs` | `src/guiding_stats.cpp`, `src/guiding_stats.h` | Bruce Waddington |
| `crates/tomoshibi/src/algorithm/identity.rs` | `src/guide_algorithm_identity.cpp` | Bret McKee; Craig Stark |
| `crates/tomoshibi/src/algorithm/hysteresis.rs` | `src/guide_algorithm_hysteresis.cpp` | Bret McKee; Craig Stark |
| `crates/tomoshibi/src/algorithm/resist_switch.rs` | `src/guide_algorithm_resistswitch.cpp` | Bret McKee; Craig Stark |
| `crates/tomoshibi/src/algorithm/lowpass.rs` | `src/guide_algorithm_lowpass.cpp` | Bret McKee; Craig Stark |
| `crates/tomoshibi/src/algorithm/lowpass2.rs` | `src/guide_algorithm_lowpass2.cpp` | Bret McKee; Craig Stark |
| `crates/tomoshibi/src/algorithm/zfilter.rs` | `src/guide_algorithm_zfilter.cpp` | Ken Self |
| `crates/tomoshibi/src/algorithm/zfilter_design.rs` | `src/zfilterfactory.cpp`, `src/zfilterfactory.h` (after mkfilter by A.J. Fisher) | Ken Self |
| `crates/tomoshibi/src/autofind.rs` | `src/star.cpp`, `src/image_math.cpp` | Craig Stark; Bret McKee |
| `crates/tomoshibi/src/transform.rs` | `src/mount.cpp`, `src/mount.h`, `src/point.h`, `src/image_math.h` | Bret McKee; Craig Stark; openphdguiding.org |
| `crates/tomoshibi/src/calibration.rs` | `src/scope.cpp`, `src/scope.h` | Craig Stark; Bret McKee |
| `crates/tomoshibi/src/mount.rs` | `src/mount.cpp`, `src/scope.cpp` | Bret McKee; Craig Stark |
| `crates/tomoshibi/src/guider.rs` | `src/guider.cpp`, `src/guider_multistar.cpp`, `src/point.h` | Craig Stark; Bret McKee; Bruce Waddington |
| `crates/tomoshibi/src/backlash.rs` | `src/backlash_comp.cpp`, `src/backlash_comp.h` | Bruce Waddington; Andy Galasso |
| `crates/tomoshibi/src/dither.rs` | `src/myframe.cpp` | Craig Stark; Bret McKee |
| `crates/tomoshibi/src/control.rs` | `src/phdcontrol.cpp`, `src/phdcontrol.h` | Andy Galasso |
| `crates/tomoshibi/src/assistant.rs` | `src/guiding_assistant.cpp`, `src/guiding_assistant.h`, `src/guide_algorithm.cpp`, `src/myframe.h`, `src/camera.cpp` | Andy Galasso; Bruce Waddington; Craig Stark; Bret McKee |
| `crates/tomoshibi/src/setup.rs` | `src/calstep_dialog.cpp`, `src/profile_wizard.cpp`, `src/scope.cpp`, `src/advanced_dialog.cpp`, `src/calibration_assistant.cpp` | Bruce Waddington; Craig Stark |
| `crates/tomoshibi/src/image.rs` | `src/image_math.cpp`, `src/image_math.h`, `src/usImage.cpp`, `src/camera.cpp` | Craig Stark; openphdguiding.org |
| `crates/tomoshibi/src/darks.rs` | `src/image_math.cpp`, `src/camera.cpp`, `src/darks_dialog.cpp`, `src/Refine_DefMap.cpp` | Craig Stark; Bruce Waddington |
| `crates/tomoshibi/src/exposure.rs` | `src/myframe.cpp`, `src/guider_multistar.cpp` | Craig Stark; Bret McKee; Bruce Waddington |
| `crates/tomoshibi/src/pipeline.rs` | `src/camera.cpp`, `src/cam_zwo.cpp`, `src/worker_thread.cpp` | Craig Stark; Robin Glover; Andy Galasso; Bret McKee |
| `crates/tomoshibi/src/log_writer.rs` | `src/guidinglog.cpp`, `src/guidinglog.h`, `src/myframe.cpp`, `src/guider_multistar.cpp`, `src/camera.cpp`, `src/mount.cpp`, `src/mount.h`, `src/scope.cpp`, `src/image_math.h` | Bret McKee; Craig Stark; Bruce Waddington; openphdguiding.org |
| `crates/tomoshibi/src/saved_calibration.rs` | `src/mount.cpp`, `src/myframe.cpp`, `src/guider.cpp` | Bret McKee; Craig Stark |
| `crates/tomoshibi-ascom/src/camera.rs` | `src/cam_ascom.cpp` | Craig Stark; Andy Galasso |
| `crates/tomoshibi-ascom/src/mount.rs` | `src/scope_ascom.cpp` | Craig Stark; Bret McKee |
| `crates/tomoshibi-runtime/src/session.rs` | `src/myframe.cpp`, `src/myframe_events.cpp`, `src/camera.cpp`, `src/guider.cpp` | Craig Stark; Bret McKee |
| `crates/tomoshibi-server/src/lib.rs`, `events.rs`, `methods.rs` | `src/event_server.cpp` | Andy Galasso |
| `crates/tomoshibi/src/algorithm/gaussian_process/mod.rs` | `src/guide_algorithm_gaussian_process.cpp` | Max Planck Society |

PHD2's Gaussian-process code in `contributions/MPI_IS_gaussian_process/`
is copyright Max Planck Society, written by Edgar D. Klenske, Stephan
Wenninger and Raffi Enficiaud, and carries its own BSD 3-Clause licence,
in `LICENSES/MPI-IS-GP.txt`.

| tomoshibi file | PHD2 source | Copyright holder |
|---|---|---|
| `crates/tomoshibi/src/algorithm/gaussian_process/gp_guider.rs` | `contributions/MPI_IS_gaussian_process/src/gaussian_process_guider.cpp` | Max Planck Society |
| `crates/tomoshibi/src/algorithm/gaussian_process/gp.rs` | `contributions/MPI_IS_gaussian_process/src/gaussian_process.cpp`, `src/covariance_functions.cpp` | Max Planck Society |
| `crates/tomoshibi/src/algorithm/gaussian_process/math.rs` | `contributions/MPI_IS_gaussian_process/tools/math_tools.cpp` | Max Planck Society |

PHD2's licence forbids using the names of its copyright holders or
contributors to endorse or promote a product derived from it without
written permission. tomoshibi states its origin and claims no endorsement.
It is not PHD2, and the PHD2 developers do not support it.

`crates/tomoshibi/src/direction.rs`, `crates/tomoshibi/src/guide_log.rs`,
`crates/tomoshibi/src/profile.rs` and `crates/tomoshibi/src/expert.rs`
are original work; the last two build on the ported files. `guide_log.rs` reads the file
format that PHD2's `src/guidinglog.cpp` writes.

`crates/tomoshibi/tests/data/phd2/` holds guide logs and data copied
unchanged from PHD2's `contributions/MPI_IS_gaussian_process/tests/gaussian_process/`:
`performance_dataset01.txt`, `02`, `03`, `07` and `08`, and `dataset01.csv`
to `dataset03.csv`. `crates/tomoshibi/tests/ppec_phd2.rs` ports that
folder's `gp_guider_test.cpp` and `guide_performance_test.cpp`.
Their licence, from that folder's README (copyright Max Planck Society), is
in `LICENSES/PHD2-MPI-IS-GP.txt`.

`crates/tomoshibi-synth` is original work and contains no PHD2 code.

In `crates/tomoshibi-runtime`, every file but `session.rs` is original
work. `session.rs` ports PHD2's fault handling; the frame loop around it is
original. In `crates/tomoshibi-server`, `format.rs` is original work.
`crates/tomoshibi-regain` and `crates/tomoshibi-phd2` are original work
and contain no PHD2 code.

`tomoshibi-regain` and `tomoshibi-phd2` depend on PulsarFab regain
(https://github.com/pulsarfab/regain), copyright 2026 Yann Ramin, under
the Apache License 2.0, whose text is in `LICENSES/regain-Apache-2.0.txt`.
The `regain-device` and `tomoshibi-phd2` programs include regain's code.
Neither includes the ZWO or QHY SDK libraries, which regain loads at run
time from a path the user gives.
