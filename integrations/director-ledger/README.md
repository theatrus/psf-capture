# Director ledger

This is the [PSF Guard Director ledger](https://github.com/theatrus/psf-guard/tree/142254ee10b36d854b20b451ec7cae758ffb8f40/crates/director/ledger)
at the same Apache-2.0 revision as Capture's Director core. The core stays
pinned in the workspace. Capture's manifest points this crate at that core.

## Skip target

The pinned ledger accepts an immutable plan and validates every operation
against it. It has no way to defer a target for one decision. Capture adds
`Ledger::evaluate_except` in `lib.rs`. It accepts goal IDs to defer. A normal
evaluation clears that list. The list lives in memory and lasts through
preparation and reservation for this selection.

The request projection in `preparation.rs` first loads the ledger's actual
attempts and saved counts. It sets the remaining attempts on deferred goals
to zero for this decision only. Selection, preparation and dispatch use that
same projection. The assignment, constraints, saved counts, reservations,
events and on-disk schema stay unchanged. The unmodified Director core still
checks every decision. See `geometry.rs` and `preparation/capture_dispatch.rs`
for the two additional call sites.

`Ledger::moonlight_costs` leaves out the deferred goals too, so it explains
the choice that was made.

When the upstream ledger supports per-decision deferral, switch the
workspace dependency back to the pinned repository and remove this copy.
Use the upstream ledger tests and the Capture plan tests when updating it.
