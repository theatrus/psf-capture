# Routines

Use **Setup → Plan → Routines** with or without a Guard pairing. Pick
the science camera. Choose **New routine**, name it and add steps.
Use the arrows to reorder. **Check** previews the duty owners.
**Save** needs configure access and an idle rig. If another browser
has saved changes, reopen the routine first.

For example, add **Check device** for the focuser, **Check tracking**
and **Snapshot**. Under **When**, select **On target**. The plan
checks the devices once the new target is ready. A failed check
pauses the plan before the first light. Inspect the fault in **Journal**,
correct it and choose **Resume**.

## Run by hand

1. Pause the run and wait for the current frame to finish.
2. Open **Manual**, choose a routine and review the steps.
3. Choose **Run once**. **Now** and **Next** follow the list.
4. Use **Cancel routine** to stop. A focus sweep returns the focuser
   before releasing it. Check the last result before resuming.

Idle rigs also accept **Run once**. Saved routines remain available for
manual use even when attached to an event. Scheduled work waits for
manual work to finish. Running a list by hand never resumes the session.

## When

Leaving the list on **Manual only** disables all automatic calls.
Each camera can have one list per event. One list can handle several
events when all its operations are allowed there.

| Event | Runs |
|---|---|
| Run start | Before local work, or when Guard first has permission to work. A completed start survives Step, Resume and a plan restart. |
| Light saved | After a saved science light and its receipt. Pausing, stopping or stepping takes priority. |
| Run end | On normal completion. Guard parks or stops tracking and requests any configured roof closure first. |
| Before target | When Guard selects a different target, before preparation. |
| On target | Once prepared, before the first light. A filter change on the same object keeps the same visit. |
| Leave target | Once when Guard leaves a prepared target, waits or finishes. |
| Target complete | The current assignment's accepted, pending and newly saved counts cover every goal on this target. A later rejection can require more work. |
| Before wait | Once when the scheduler starts waiting, even across repeated polls. |
| After wait | At the next acquisition or normal finish. Pausing by hand is separate. |
| Unsafe | After the safety response. Read-only. |
| Safe again | After recovery from unsafe conditions. Read-only. |

Guard checks dispatch, time and geometry before reserving the light.
Dawn cancels a pending routine before parking. Safety can preempt
optional work. **Unsafe** and **Safe again** can record a snapshot or
note, check a device or check tracking. Neither can authorize motion
or resume a paused run.

## Limits

- Up to 32 lists, 16 steps per list and 300 seconds of explicit waits
  per list. Use **Note** for short text up to 160 characters.
- **Cool** runs at start or by hand. Use a single owner for cooling.
- **Autofocus** runs at start, on target, after a light or by hand.
  Check tracking first. Turn off conflicting refocus triggers and
  post-flip refocus before assigning automatic AF.
- **Dither** needs active guiding. For automatic use choose **Light saved**
  and turn off the run's dither cadence and mount dither.
- Camera lights belong to the sequence or Guard. Flip and shutdown
  remain with the run and the safety supervisor.
- No shell commands, scripts, nested lists or loops. The daemon checks
  the list again when admitting a run. Unavailable devices, holds and
  safety limits still apply.

## Results and recovery

Open **Recent** or a **Journal** entry for the steps, results, operator
and elapsed time. A failed routine holds further acquisition. A light
already saved keeps its receipt. A restart during a list records an
interruption. Choose **Review**, inspect the actual equipment and use
**Reviewed** to acknowledge that invocation. Capture records who
reviewed it. Unfinished steps stay skipped. Review alone starts no work.

The API uses `/api/v1/routines`. GET returns the book, duty owners,
active work, interruptions and recent results. POST the edited book
to `/check` to preview it, then PUT the book with its original revision
to save. POST `{"name":"Preflight","revision":1}` to `/start`.
Use the invocation's `id` for `/cancel` or `/ack`. The revision and ID
checks keep stale controls from running changed steps or cancelling
a later invocation.
