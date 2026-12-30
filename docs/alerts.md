# Rig alerts

**Journal → Alerts** shows two independent channels.

| Channel | Runs on | Choose it for |
| --- | --- | --- |
| Browser alerts | One connected tab | The target, context and a link to the next action |
| Rig alerts | The daemon | A receiver that can reach you after the tab closes |

## Connect a receiver

1. Choose a receiver you control. It should accept a JSON POST,
   return a 2xx response promptly and route alerts to your preferred
   notification service.
2. Create `alerts.json` in the daemon's data folder. Use HTTPS for a
   remote receiver. HTTP is allowed only at `127.0.0.1` or `[::1]`.
   Keep the file private to the daemon account.
3. Restart the daemon between runs to apply changes. Removing the file
   and restarting turns delivery off.
4. Sign in to the rig console with configure access. Choose **Journal →
   Alerts → Send test**. Check the receiver as well as the delivery
   status. A successful POST confirms acceptance by the receiver only.

This example assumes a receiver already listening on the rig.

```json
{
  "rig": "Pier 1",
  "url": "http://127.0.0.1:9180/capture",
  "retry": false
}
```

The optional `bearer` field is for receivers that require authentication.
Keep credentials out of the rig label. Missing configuration leaves delivery
off. Invalid configuration shows an error in **Rig alerts**. The daemon
continues running. The API and the read-only MCP tool
`get_alerts` expose counters and safe diagnostics. Only the rig console can
send a test. The API cannot set the destination or message body.

## Read a message

```json
{
  "id": "c6788844-6440-4e8f-bf4e-42dd8b8b79f3",
  "at_ms": 1798560512345,
  "rig": "Pier 1",
  "level": "hold",
  "title": "Run paused",
  "action": "Review hold",
  "page": "run"
}
```

The `X-Capture-Event` header carries the same ID. The timestamp is Unix
time in milliseconds. The page names a console destination. The receiver
gets the configured rig label and fixed phrases. Target names, raw device
messages, operator identities, file paths and frame data stay out of the
payload.

| Level | Examples |
| --- | --- |
| `fault` | Unsafe rig, lost device, failed focus, missing command confirmation, checkpoint failed, recovery blocked |
| `hold` | Run needs attention, cloud hold, equipment hold, monitor off, restart review |
| `clear` | Reconnected device, cleared safety state, resumed exposure run, recovery checked |
| `done` | Run or plan complete |
| `test` | A person chose **Send test** |

## Delivery limits

Opening the console and replaying journal entries do not resend earlier
messages. Requests have a five-second timeout. Capture disables the
[HTTP client's redirects](https://docs.rs/reqwest/latest/reqwest/struct.ClientBuilder.html#method.redirect)
and automatic retries. For a receiver that deduplicates by ID, you can
opt into one retry after two seconds with `"retry": true`. See the
[HTTP guidance on retrying POST](https://www.rfc-editor.org/rfc/rfc9110.html#section-9.2.2).
The extra attempt uses the same ID after a transport failure or a 5xx
without a Retry-After header. Tests run once, at most every 30 seconds.

One request can be in flight and up to 16 messages can wait. New alerts
displace the oldest waiting non-test message when full. Tests cannot
displace a rig alert. Items older than a minute expire. **Dropped** counts
expired or displaced messages and gaps detected on the event stream.
**Failed** counts deliveries without confirmation. Check the receiver and
the local journal if either rises.

The queue and counters belong to the current rig session. A restart or
equipment change clears them. Alerts require a running daemon and a reachable
receiver. Keep an independent outage monitor for host or network failures.
