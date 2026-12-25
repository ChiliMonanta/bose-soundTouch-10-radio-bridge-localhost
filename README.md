Bose SoundTouch 10 — Radio Bridge (on-speaker)
==============================================

[![CI](https://github.com/ChiliMonanta/bose-soundTouch-10-radio-bridge-localhost/actions/workflows/ci.yml/badge.svg)](https://github.com/ChiliMonanta/bose-soundTouch-10-radio-bridge-localhost/actions/workflows/ci.yml)

**Bring your SoundTouch 10's preset buttons back to life — with nothing but the
speaker itself.**

On 2026-05-06 Bose shut down its cloud, and the physical 1–6 preset buttons
stopped playing internet radio. This project puts them back. A tiny program runs
*inside* the speaker, answers the handful of "cloud" requests it still makes, and
hands back the stream your button should play. No cloud, no subscription, no
AWS, no always-on server on your network, no phone app in the loop — just the
speaker, exactly as it was meant to work. The physical 1–6 buttons really play
again. It's a single ~615 KB binary that installs over SSH, starts itself at
boot, points the speaker at itself and pairs it automatically, and even gives
you a little web page to search web radio and drop stations onto buttons 1–6.
Set it up once and forget it's there.

This is the on-speaker successor to
[bose-soundTouch-10-radio-bridge](https://github.com/ChiliMonanta/bose-soundTouch-10-radio-bridge)
— the same idea, but with the Go/AWS-Lambda cloud bridge rewritten in Rust to
run entirely on the hardware. If you'd rather run it as a cloud service instead,
that original repo still has the Go/Lambda version.

## The station browser

A page the bridge serves at `/stations`: search web radio, pick a station,
assign it to a preset button. The speaker updates within seconds.

![The station browser served by the bridge: search on the left, the six preset buttons with their stations on the right](docs/images/station-browser.png)

## The status page

`/status` shows, at a glance, what the bridge is doing: uptime, request
counters, the self-configuration state (including whether the loop-breaker has
given up), and the presets with the result of the last sync. A machine-readable
`/status.json` mirrors it.

![The bridge status page: self-configuration, request counters and presets](docs/images/status-page.png)

## Why it's nice

- **The physical buttons play.** Press 1–6 and the speaker plays the station,
  resolved through the bridge — the whole point, proven on real hardware.
- **Runs on the speaker.** No external host, no AWS, nothing else to keep online.
- **Tiny.** Rust, zero dependencies, statically linked. ~615 KB versus 5.7 MB for
  the Go binary; a few hundred KB of RAM.
- **Self-configuring.** On start it points the speaker's cloud URLs at itself,
  pairs the speaker so the buttons work, and activates it all — no reboot, no
  manual step — guarded so it can never loop.
- **Pick stations from your browser.** The `/stations` page searches web radio and
  writes the preset straight to the button.
- **Honest about audio.** The bridge only ever returns a stream URL; the speaker
  fetches the audio directly from the station. Your music never passes through it.

## How it works

The speaker still asks a few "cloud" endpoints (marge / bmx / orion) to resolve a
`LOCAL_INTERNET_RADIO` preset. The bridge answers those locally and returns the
stream URL; the speaker then streams directly from the radio provider.

```
  press preset ──▶  speaker ──▶  bose-bridge (on the speaker)
                      │                │  returns stream URL
                      ▼◀───────────────┘
                 radio edge server  ──▶  audio (direct to the speaker)
```

## Install

You need root SSH on the speaker, which needs **firmware 26.0.1 or older**
(newer firmware locks the settings the installer uses — if yours is newer,
[downgrade first](docs/firmware.md)). This was developed and tested on
`26.0.1.46256.3990103` (SoundTouch 10, `sm2` / `rhino`). Set the speaker's IP
once, then run two steps — in Bash (macOS / Linux / Git-Bash / WSL) or in
Windows PowerShell.

**1. Get the files.** Download the latest release — a prebuilt binary plus the
install scripts — and unzip it:

[**Releases → latest**](https://github.com/ChiliMonanta/bose-soundTouch-10-radio-bridge-localhost/releases/latest)

*(Or build the binary yourself — see [docs/development.md](docs/development.md).)*

**2. Run the two steps** from the unzipped folder (from a source checkout the
scripts are under `scripts/`):

Bash (macOS / Linux / Git-Bash / WSL):

```sh
export DEVICE_IP=192.168.1.50     # your speaker's IP, shared by all scripts
bash enable-ssh.sh                 # 1. turn on root SSH  (reboots the speaker once)
bash install.sh                    # 2. install the bridge + boot hook
```

Windows PowerShell:

```powershell
$env:DEVICE_IP = "192.168.1.50"   # your speaker's IP, shared by all scripts
.\enable-ssh.ps1                    # 1. turn on root SSH  (reboots the speaker once)
.\install.ps1                       # 2. install the bridge + boot hook
```

> **Heads-up:** step 1 reboots the speaker. If a marge account is set this can
> wipe the local presets — the script checks and warns first. Details in
> [docs/enable-ssh.md](docs/enable-ssh.md).

Then browse to:

- `http://<speaker-ip>:8181/` — home page, with links to both pages below
- `http://<speaker-ip>:8181/stations` — search and assign stations
- `http://<speaker-ip>:8181/status` — uptime, presets, sync and self-config state

## Status

| Part | State |
|---|---|
| Bose endpoint emulation (1:1 with the Go bridge) | done, tested |
| YAML config + hot reload | done, tested |
| Preset sync to the speaker (`:8090/storePreset`) | done, tested against a fake speaker |
| ARMv7 static build | done: **~615 KB**, verified under qemu |
| Station browser UI (`/stations`) + status page (`/status`) | done |
| Installer over SSH + boot hook + supervisor with restart limit | done; boot auto-start + restart-on-crash **proven on the real speaker** |
| Self-configuration via ETAP (`margeServerUrl` etc.) | **tested on the real speaker**: repoints the URLs (no reboot), re-syncs presets, and auto-pairs the speaker (Mode B) so the buttons work |
| **Physical preset buttons 1–6** | **working on the real speaker** — press a button and it plays, resolved through the bridge (see [Mode B](docs/development.md#physical-preset-buttons-mode-b)) |
| Full on-device run of the bridge binary | **done**: install, self-config, preset sync, **physical-button playback through the bridge**, and the live `/stations` save flow all verified on the real speaker |

## Documentation

- **[docs/development.md](docs/development.md)** — build, config format, full
  endpoint list, self-configuration, target platform. Start here for anything
  technical.
- [docs/architecture.md](docs/architecture.md) — C4 diagrams and a sequence
  diagram for each scenario (boot, button press, programming, recovery…).
- [docs/enable-ssh.md](docs/enable-ssh.md) — enabling (and persisting) root SSH.
- [docs/firmware.md](docs/firmware.md) — downgrading the speaker to firmware
  26.0.1 (only needed if yours is newer).
- [docs/install-notes.md](docs/install-notes.md) — install layout and boot hook.

## Security

The bridge **trusts your LAN**. On the speaker it restricts the Bose
cloud-emulation endpoints (marge / bmx / orion) to loopback, but the `/stations`
and `/status` pages — and the preset API behind them — are reachable by anyone
on your network, with no authentication. Enabling SSH also leaves `root` with no
password until you set one; `lock-ssh.sh` / `lock-ssh.ps1` does that, and the
SSH scripts offer it when you make SSH persistent. See
[docs/enable-ssh.md](docs/enable-ssh.md) for the details and trade-offs.

Found a vulnerability? Please report it privately — see
[SECURITY.md](SECURITY.md) — rather than opening a public issue.

## License

MIT, see [LICENSE](LICENSE).
