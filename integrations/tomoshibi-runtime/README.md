# Guide runtime

Tomoshibi’s `RigProfile` can select Predictive PEC and set its gains and
minimum move. At the pinned revision, it cannot pass a known worm period to
the algorithm. `Session` owns the mount and exposes only a read-only view.

This adapter uses the original [runtime](https://github.com/theatrus/tomoshibi/tree/0c361f0cf285d3939f00d429ce4ad242ffc57b46/crates/tomoshibi-runtime/src).
`src/runner.rs` is unchanged. `src/session.rs` has one extra implementation
at the end, `Session::with_ra_algorithm`. The runner takes a concrete
`Session`, which is why both files are here. All other modules, including
the Gaussian process itself, come from the workspace pins. Upstream
licences and notices are included with whitespace normalised.

When updating Tomoshibi, refresh the two files from the new revision and
keep the extra implementation until the runtime supports configuring the
period or supplying an algorithm. Then switch `capture-guide` back to
`tomoshibi-runtime` and remove this adapter. Run the guide simulations
and the periodic-error tests after updating.
