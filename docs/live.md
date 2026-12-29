# PSF Guard Live

Open a rig’s **Run** screen from a browser signed in to PSF Guard. The
rig makes an outbound WebSocket connection to a small relay on the Guard
computer. No inbound port is needed at the observatory. A break in the
connection leaves the rig running with its existing plan and safety rules.

## On the Guard computer

1. Enable Guard accounts and serve Guard over HTTPS. Protect the relay
   host and TLS endpoint like the Guard server. The rig trusts this host
   to identify the signed-in user. Use the same Capture build on the
   rig and relay, including the bundled console.
2. Start the relay on loopback. Use Guard’s private HTTP address for
   `--guard` and its public HTTPS address for `--public-url`.

   ```sh
   psf-capture live-relay --listen 127.0.0.1:7341 \
     --guard http://127.0.0.1:3000 --public-url https://guard.example.org
   ```

3. Send `/capture/` on Guard’s **existing HTTPS origin** to that listener.
   Keep Guard’s other routes, including `/api/`, on Guard. Preserve Host,
   Origin, cookies, the WebSocket upgrade, Authorization and
   `X-PSF-Director-Profile`. Disable response buffering and caching.
   Exclude credential headers, cookie values and payloads from logs.

Example for an existing nginx site, using its
[WebSocket upgrade](https://nginx.org/en/docs/http/websocket.html)
and [proxy directives](https://nginx.org/en/docs/http/ngx_http_proxy_module.html).

```nginx
# In http {}
map $http_upgrade $capture_connection {
    default upgrade;
    ''      close;
}

# In Guard's HTTPS server {}
location ^~ /capture/ {
    proxy_pass http://127.0.0.1:7341;
    proxy_http_version 1.1;
    proxy_set_header Host $http_host;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $capture_connection;
    proxy_buffering off;
    proxy_cache off;
    proxy_read_timeout 70m;
}
```

For a Guard served under a prefix such as `/guard/`, expose
`/guard/capture/` there and strip just `/guard` when routing to the
relay. The daemon uses the paired address including its prefix.
Plain HTTP is allowed for loopback tests only.

## On the rig

1. In **Setup › Plan**, pair with the public Guard address and a Director
   code from **Rig setup › Plugins**.
2. Open **Live access**. Select **Add user**. Enter the exact Guard
   username and select **View** or **Operate**. Save.
3. Once connected, use **Open Live** in a browser signed in to Guard.
   The address ends in `/capture/rigs/<rig UUID>/`. It contains no secret.
4. To revoke access, remove the name and save. Remove all names to turn
   the link off. Pairing again starts with an empty list. Revoke old names
   before reusing usernames in Guard.

| Guard session | Rig grant | Effective access |
| --- | --- | --- |
| Anonymous, expired or missing | Any | Denied |
| Signed in | None | Denied |
| Read only | View or Operate | View |
| Read/write | View | View |
| Read/write | Operate | Operate |

Operate can move equipment. Setup changes, safety overrides, local
accounts, pairing codes and MCP stay outside Live. The rig checks its
current grant and safety rules on each command. The journal marks
accepted actions with the Guard name and **Live**.

## Add the Guard button

The [dashboard patch](../integrations/psf-guard-live.patch) adds
**Open console** to cards and table rows in **Rigs › Live** in the Guard
web app. The link appears when the current browser can open the rig.
The direct URL works without the patch.

The patch targets [Guard c625951](https://github.com/theatrus/psf-guard/tree/c6259517469a74be75f67a84f6141b2e4f74d030).
From a Guard checkout run the following, then rebuild and deploy Guard
using its usual frontend build.

```sh
git apply --check /path/to/psf-capture/integrations/psf-guard-live.patch
git apply /path/to/psf-capture/integrations/psf-guard-live.patch
```

## Check the link

- **Offline** — Check the pairing, relay listener, public Host,
  WebSocket upgrade and certificate trust on the rig. The daemon retries
  with a delay up to 30 seconds.
- **Sign in** — Use a named browser session on the same Guard origin.
  An anonymous loopback session or API token cannot open Live.
- **Access denied** — Check the exact username and save the grant locally.
  Guard read-only accounts stay read-only.
- **Preview stalls** — Check proxy buffering. The event stream needs
  unbuffered delivery. A slow image has its own transfer window.
- **Build mismatch** — Update rig and relay together. The relay compares
  scripts, styles and pages with its own console before serving them under
  the Guard origin.
- **No response after a command** — Check the local rig or reconnect and
  read the journal before sending it again. A lost reply can mean the
  command already ran. The relay never replays it.

## Protocol and tests

Guard verifies the existing Director credential with the paired rig’s
read-only upload-settings endpoint even if uploads are disabled. The
relay checks the browser through Guard’s session-status endpoint. Active
streams recheck the session and pairing every five seconds. The rig
receives the username and role ceiling, request path, method, JSON and
optional event cursor. Browser cookies stay at Guard. The daemon sends
only approved content types, status and body across the link.

Run `cargo test --locked -p capture-server live::` and, with a freshly
built debug daemon, `npx playwright test live.spec.ts` under `console/`.
They use a simulated Guard, a real relay and a simulated camera. For the
optional dashboard test, point `PSF_TEST_GUARD_CLI` at an absolute path
to a patched Guard CLI and run `npx playwright test guard.spec.ts`.
The test uses a temporary registry, account and image directory.

Verified on Windows with Guard 0.17.0-dev at the revision above, its
patched web dashboard, the relay and a simulated Capture rig. Chromium
and WebKit passed at 1440×900 and 390×844. The check issued a real
Director code, paired the rig, launched its console, saved one light,
signed out and opened the image with a read-only account. This used a
loopback HTTP proxy. Public TLS, observatory hardware and managed-plan
grading are separate checks.
