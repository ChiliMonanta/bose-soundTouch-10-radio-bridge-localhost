Development & reference
=======================

Everything beyond the pitch: how to build it, the config format, the full
endpoint list, how the speaker self-configures, and the target platform. For the
quick "what is this / how do I use it" overview, see the [main README](../README.md);
for diagrams (C4 + a sequence diagram per scenario), see
[architecture.md](architecture.md).

## Contents

- [Configuration](#configuration)
- [Preset sync](#preset-sync)
- [Build](#build)
- [CI and releases](#ci-and-releases)
- [Endpoints](#endpoints)
- [Speaker self-configuration (ETAP)](#speaker-self-configuration-etap)
- [Physical preset buttons (Mode B)](#physical-preset-buttons-mode-b)
- [Enabling SSH](#enabling-ssh)
- [Target platform](#target-platform)

## Configuration

See [../config/bose-bridge.yaml](../config/bose-bridge.yaml):

```yaml
listen: 0.0.0.0:8181          # ports 80, 8080, 8090, 8091, 17000 are taken by the speaker
log_level: info               # info | debug
speaker_api: 127.0.0.1:8090   # speaker's local web API
sync_presets: true            # write presets at start and on file change
presets:
  - slot: 1
    name: P1
    url: https://live1.sr.se/p1-aac-320
    image: https://example.com/p1.png   # optional
```

Config lookup order (unless `-c <file>` is given):
`/mnt/nv/bose-bridge/bose-bridge.yaml`, `/etc/bose-bridge.yaml`, `./bose-bridge.yaml`.
Without a config file the bridge runs with defaults and serves legacy presets.

The file is a small YAML subset: `key: value`, comments, quoted strings and
the block list under `presets`. Errors are reported with line numbers:

```sh
bose-bridge --check -c bose-bridge.yaml
```

The file is re-read within ~5 seconds of a change (`listen` requires a restart).
An invalid file is ignored and the previous config stays active. The
`/stations` page writes to this file through `POST /api/preset`, rewriting only
the `presets:` block and leaving the rest byte-for-byte.

### Network exposure

The bridge binds `0.0.0.0:8181`, but when it runs on the speaker (loopback
`speaker_api`) the Bose cloud-emulation endpoints — `marge` / `bmx` / `orion` /
registry / account, and the catch-all — are **restricted to loopback peers**.
The speaker reaches them over `127.0.0.1`, so nothing on the LAN needs them; a
non-local request gets `403`. The human-facing `/status`, `/status.json`,
`/stations` and their `/api/preset[s]` helpers stay reachable from the LAN so
you can open the station browser from a phone or laptop. These pages have no
authentication, so anyone on the LAN can read the status and assign presets —
treat the LAN as trusted, or put the speaker on a segment you control. Off the
speaker (a dev run where the speaker points at a LAN address) nothing is
restricted.

## Preset sync

The first pass after startup is a **reconcile**: whatever is already on the
speaker wins. The bridge reads `GET /presets`, and if any slot has a station
(a non-empty `location` — a blank or absent element never counts, so we are not
fooled by how the firmware represents an empty button) the speaker is treated
as authoritative: the bridge mirrors those presets into the config file and
pushes nothing, so it never overwrites stations already on the buttons. Only
when the speaker is entirely empty (fresh, flashed, or it lost everything) does
the bridge push the config presets to seed it.

The reconcile **never writes a config that drops presets.** It only mirrors a
speaker whose presets it can all decode back from its own base64url `location`.
If the speaker holds anything it does not recognise (a Spotify preset, an old
cloud token), it leaves **both** the config and the speaker untouched for that
pass — rather than rewrite the config from a partial view and risk emptying or
shrinking it (which `/full` could then propagate to the buttons). A speaker with
fewer presets than the config is not "dropping" anything: empty slots stay
empty, so the config legitimately mirrors to fewer.

The reconcile happens-before the self-config bounce: that bounce clears the
presets, so self-config waits (bounded) for this first pass to finish reading
them before it fires — the import can never lose a race to the wipe.

Every later sync — a config reload, a `/stations` save, the post-bounce
re-sync — is a plain push: it writes (`POST /storePreset`) only the slots that
differ, so an explicit edit always reaches the speaker and is never
re-imported. Slots not listed in the config are left untouched. While the
speaker API is not up yet (boot), it retries every 10 s for 5 minutes.

Because the config file mirrors the speaker, programming a button through the
bridge updates both and they can never drift; if the speaker ever loses its
presets, the saved config seeds them back.

Because `speaker_api` is configurable, the same binary can also run on a PC
during development and manage a speaker over the LAN.

Stations live in the config, not in the presets. Presets written by the bridge
store `{"slot":N, ...}`; at play time the URL is looked up in the YAML. Changing
a station = editing the file (or using the `/stations` page). The bridge then
also rewrites the preset button names on the speaker. Presets created with the
old `setup-presets.sh` (base64 JSON with `streamUrl`) keep working.

## Build

Everything builds in Docker (no local Rust needed), on Windows, macOS or Linux:

```sh
docker build -t bose-bridge-build .
docker run --rm -v "$PWD":/src -v bose-bridge-cache:/cache bose-bridge-build
```

PowerShell: replace `"$PWD"` with `"${PWD}"`.

This runs `cargo fmt --check`, `clippy`, the tests, builds
`armv7-unknown-linux-musleabi` (static, soft-float: works regardless of the
speaker's libc / float ABI) and smoke-tests the binary under qemu.

Output: `dist/bose-bridge-armv7` (~615 KB).

With a local Rust toolchain: `cargo test`, `cargo run -- -c config/bose-bridge.yaml`.

### VS Code dev container

The same image is the dev container (`.devcontainer/devcontainer.json`):

1. Install the *Dev Containers* extension and open this folder.
2. Run **Dev Containers: Reopen in Container**.
3. In the container terminal: `sh scripts/build.sh` (full build), or
   `cargo run -- -c config/bose-bridge.yaml` (local server, port 8181 forwarded).

It includes rust-analyzer, clippy, the ARMv7 cross linker, qemu, and
`ssh`/`scp`/`nc` for reaching the speaker. Build output is cached in the
`bose-bridge-cache` volume, shared with the CLI build.

## CI and releases

- `.github/workflows/ci.yml`: on push to `main`, pull requests and manually.
  Builds the same Docker image and runs `scripts/build.sh`. The binary is
  uploaded as the `bose-bridge-armv7` artifact; its size is shown in the run summary.
- `.github/workflows/release.yml`: push a tag matching the Cargo.toml version
  to publish a GitHub release:

  ```sh
  git tag v0.1.0 && git push origin v0.1.0
  ```

  The workflow checks the tag matches `Cargo.toml`, builds the ARMv7 binary, and
  publishes a release whose main asset is **`bose-bridge-<tag>.zip`** — a flat,
  ready-to-install bundle: the binary, the example config, the supervisor + boot
  hook, both installers (`install.sh` / `install.ps1`), both SSH enablers
  (`enable-ssh.sh` / `enable-ssh.ps1`), a `README.md` with the version and
  install steps, and `SHA256SUMS`. The loose binary and the zip's checksum are
  attached too. The zip's README is generated from
  [../scripts/release/README.md](../scripts/release/README.md) (its `@VERSION@`
  is filled in). The installers find their files either in the repo layout or
  next to themselves (the zip's flat layout), so the same scripts work both ways.

## Endpoints

| Method | Path | Response |
|---|---|---|
| GET | `/healthz` | `ok` |
| GET | `/status`, `/status.json` | human status page / JSON: uptime, request counters, presets, last preset sync, and self-config state (incl. whether the breaker gave up) |
| GET | `/stations` | station browser UI: search web radio and assign stations to preset buttons |
| GET/POST | `/api/presets`, `/api/preset` | the station UI's data: list presets as JSON; `POST {slot,name,url}` writes one preset (only the `presets:` block of the YAML changes) and the sync pushes it to the button |
| POST | `/api/play` | `POST {name,url}` plays a station on the speaker now (via `:8090/select`), without storing it to a preset — the station UI's ▶ button |
| GET | `/api/now_playing` | `{playStatus, streamUrl}` mirrored from the speaker, so the station UI keeps a loading spinner up until the tapped station actually plays |
| POST | `/marge/streaming/support/power_on` | `{}` |
| GET | `/marge/streaming/account/{id}/full`, `/provider_settings`, `/sources` | Bose XML |
| POST/PUT/DELETE/GET | `/marge/streaming/account/{id}/device/...` | pairing: `201`/`200` with `<device>` (echoes the speaker's `deviceid`); `.../group/` → `<groups/>` |
| GET | `/marge/streaming/sourceproviders` | Bose XML |
| GET | `/marge/streaming/device/{id}/streaming_token` | `Authorization` + `ETag` headers |
| GET | `/bmx/registry/v1/services`, `/` | BMX registry JSON pointing orion at this bridge |
| GET | `/core02/svc-bmx-adapter-orion/prod/orion/{b64}` (+ `/orion/...` aliases, `?data=`) | BMX playback JSON |
| any | everything else | `200 {}` |

`/marge/...` routes are also served without the `/marge` prefix.
Orion payload: base64url JSON, either `{"slot":N}` (looked up in config,
with optional `streamUrl` fallback) or legacy `{"streamUrl":"...","name":"..."}`.

## Speaker self-configuration (ETAP)

When it runs on the speaker (loopback `speaker_api`), the bridge **configures
the speaker itself** at start: it reads the speaker's ETAP config, and if the
marge / bmx / stats / swUpdate URLs do not already point at it, sets them (to
`http://127.0.0.1:<port>/...`) and bounces the `STSCertified` cloud daemon so
they take effect — no reboot, no manual step. It is idempotent (does nothing if
already pointed at the bridge) and guarded: it only repoints the speaker after
its own `/healthz` answers, and it will **not** bounce the daemon while a marge
account is set (that would wipe the local presets), logging what to do instead.
It then pairs the speaker so the physical buttons work — see
[Physical preset buttons (Mode B)](#physical-preset-buttons-mode-b).

Loop protection: a persistent circuit breaker (`selfconfig.state` next to the
config) makes it give up after a few activation attempts that never reach a
stable configured state, so a misconfiguration can never cause an endless
reboot/bounce loop; it writes `selfconfig.FAILED` when it trips. To disable
self-configuration entirely on a running device, create `selfconfig.off` in the
config directory.

The equivalent manual commands (e.g. for first-time setup from a PC, or if you
disable self-configuration):

```sh
BRIDGE=127.0.0.1:8181   # or <speaker-ip>:8181 if the speaker rejects loopback
printf "sys configuration margeServerUrl http://$BRIDGE/marge\r\n" | nc -w3 "$SPEAKER_IP" 17000
printf "sys configuration bmxRegistryUrl http://$BRIDGE/bmx/registry/v1/services\r\n" | nc -w3 "$SPEAKER_IP" 17000
printf "envswitch boseurls set http://$BRIDGE http://$BRIDGE\r\n" | nc -w3 "$SPEAKER_IP" 17000
printf "sys reboot\r\n" | nc -w3 "$SPEAKER_IP" 17000
```

## Physical preset buttons (Mode B)

The physical 1–6 buttons do **not** play from the speaker's local `/storePreset`
presets. They recall from the speaker's *marge account* preset list, which the
speaker syncs from `GET /account/{id}/full` on every boot and at pairing. With no
account (or an account whose `/full` has no presets) the buttons have nothing to
recall and blink amber; only `POST :8090/select` works, because it plays a
`ContentItem` directly. (Proven on the device: a long button press stores the
playing item into the account via `PUT .../preset/{n}`, and a short press then
recalls it; local-only presets never drive the buttons.)

So the bridge runs **Mode B**: it pairs the speaker with its **own device id** as
the marge account, and serves that device — with the presets embedded — in
`/full`. Then:

- `setMargeAccount` (account id = the 12-hex `deviceID` from `:8090/info`) makes
  the speaker register and keep the account across reboots.
- `GET /account/{deviceID}/full` returns `<devices><device deviceid="…">` whose
  `<presets>` are the config presets in the **soundcork layout**
  (`<preset buttonNumber="N">`). This is the only preset format the speaker
  accepts without rebooting: every timestamp inside a `<preset>` must be the
  `2012-09-19T12:43:00.000+00:00` default — an RFC3339 `Z` timestamp there
  crashes the parser and the speaker reboots ~60 s later. The `<location>` is the
  same base64url payload used for Orion playback.
- The speaker syncs those presets into its account list → the buttons recall them
  → a press resolves through Orion and plays.

The bridge does the pairing **automatically** on start (self-config reads the
device id from `:8090/info` and POSTs `setMargeAccount`). It re-pairs even when
already paired, which forces the speaker to re-sync its account presets — needed
after a hard power-cycle, where the account and source survive but the boot-time
`/full` sync can be missed if the bridge was not up yet, leaving the buttons
empty until the next pairing. A real marge account (an id that is not this
device's) is left untouched.

The manual equivalent (the `BRIDGE`/`SPEAKER_IP` setup above must be in effect):

```sh
DEVICE_ID=$(curl -s "http://$SPEAKER_IP:8090/info" | sed -n 's/.*deviceID="\([0-9A-F]*\)".*/\1/p')
curl -s -X POST "http://$SPEAKER_IP:8090/setMargeAccount" \
  -d "<PairDeviceWithAccount><accountId>$DEVICE_ID</accountId><userAuthToken>bridge</userAuthToken></PairDeviceWithAccount>"
```

The full marge/bmx/orion protocol, both operating modes and the finicky preset
format are implemented in [`src/routes.rs`](../src/routes.rs), with the Mode B
details in the section above.

## Enabling SSH

Root SSH is off on stock firmware and must be enabled once before installing.
See [enable-ssh.md](enable-ssh.md) for the script and the manual steps.

## Target platform

From firmware analysis (26.0.1, variant "rhino"), confirmed on the real device:

- 32-bit ARM (`armv7l`), Linux **3.14.43**, BusyBox userland, U-Boot 2014.07
- rootfs: UBIFS on NAND, mounted read-only, A/B slots (`File-System-Ping` / `-Pong`)
- persistent storage: `/mnt/nv` (UBIFS, read-write, ~30 MB free), survives reboots
- Bose daemons are supervised by `shepherdd` (`/opt/Bose/etc/Shepherd-*.xml`)
- the bridge installs to `/mnt/nv/bose-bridge/` with a boot hook in
  `/etc/init.d/S99bose-bridge` (the only rootfs change)

Requires firmware 26.0.1 or older (see the [original repo](https://github.com/ChiliMonanta/bose-soundTouch-10-radio-bridge)
for the downgrade procedure).
