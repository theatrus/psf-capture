# Update Capture

Use a trusted local release. Keep the original program and its
`regain-device` worker together. Unpack the new pair in a separate folder.
Keep any required SDKs and catalogs available to the service account.

## Stop

Finish the run. Stop tracking and motion, switch the panel off, and check
the roof and mount at the rig. Resolve any [restart hold](recovery.md)
and [check interrupted removals](recovery.md#local-copies).
Stop the installed service and back up the data folder, including the
SQLite journal and its companion files. Keep your image backup separate.

```sh
psf-capture service stop
psf-capture service check --data-dir /data/rig
```

Use your regular install account on Linux or macOS. On Windows, use an
administrator terminal under the install account. The examples use
`/apps/old`, `/apps/new` and `/data/rig`. Substitute your absolute paths.
Omit `--data-dir` for the default folder.

## Preview

Run the **new** program. Give `--from` the directory of the installed
program. Confirm both program paths, data folder, trigger and sample time.

```sh
/apps/new/psf-capture service update --from /apps/old --data-dir /data/rig
```

A preview checks the registered job, the journal, the last shutdown and
exclusive access. The daemon and all watchdogs must have finished. It
rejects unfinished work, a pending review or an incomplete start. It
doesn't probe equipment, fetch files or verify the publisher.

## Switch

```sh
/apps/new/psf-capture service update --from /apps/old --data-dir /data/rig --apply
/apps/new/psf-capture service check --data-dir /data/rig
/apps/new/psf-capture service start
```

Only the executable path changes. The job keeps the working directory,
arguments, trigger and account. Explicit worker and SDK paths still point
to the same files. Check their compatibility before starting. Open **Run**
and verify live readings and the most recent saved frame.

## Roll back

If registration fails, Capture tries to restore the previous job and checks
it again. If it cannot verify the result, leave the service stopped and
reinstall the previous release with the original options.

To reverse a successful switch, stop the service and run the previous
program with the two directories exchanged. Preview before applying.

```sh
/apps/old/psf-capture service update --from /apps/new --data-dir /data/rig
/apps/old/psf-capture service update --from /apps/new --data-dir /data/rig --apply
```

The switch leaves data in place. An older release can refuse a newer
database or checkpoint format. Keep the newer journal and images intact.
If the old program predates `service update`, use its installer and the
recorded options only after checking format compatibility.
