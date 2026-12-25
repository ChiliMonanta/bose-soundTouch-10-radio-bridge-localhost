bose-bridge @VERSION@
=====================

On-speaker replacement for the Bose SoundTouch 10 cloud, so the physical
1-6 preset buttons play internet radio again. This archive has everything
needed to install it on the speaker. Full project:
https://github.com/ChiliMonanta/bose-soundTouch-10-radio-bridge-localhost

Version: @VERSION@

## What's in here

| File | |
|---|---|
| `bose-bridge-armv7` | the bridge, a static ARMv7 binary (runs on the speaker) |
| `bose-bridge.yaml` | example config (preset buttons 1-6) |
| `run.sh`, `S99bose-bridge` | supervisor + boot hook (installed for you) |
| `install.sh` / `install.ps1` | installer, Bash / PowerShell |
| `enable-ssh.sh` / `enable-ssh.ps1` | one-time root-SSH enabler, Bash / PowerShell |
| `lock-ssh.sh` / `lock-ssh.ps1` | set a root SSH password (optional hardening) |
| `SHA256SUMS` | checksums |

## Requirements

- SoundTouch 10 on firmware **26.0.1 or older** (ETAP is locked on newer).
- Root SSH on the speaker (step 1 enables it).
- An SSH client: Windows has `ssh.exe` built in; macOS/Linux have `ssh`.

## Install

Set your speaker's IP once, then run the two steps. Use the `.ps1` scripts on
Windows PowerShell, or the `.sh` scripts in Bash (macOS/Linux/Git-Bash/WSL).

PowerShell:

```powershell
$env:DEVICE_IP = "192.168.1.50"     # your speaker's IP
.\enable-ssh.ps1                      # 1. turn on root SSH (reboots once)
.\install.ps1                         # 2. install the bridge + boot hook
```

Bash:

```sh
export DEVICE_IP=192.168.1.50        # your speaker's IP
bash enable-ssh.sh                     # 1. turn on root SSH (reboots once)
bash install.sh                        # 2. install the bridge + boot hook
```

If root SSH is already enabled, skip step 1.

## After installing

- Browse to `http://<speaker-ip>:8181/stations` to search web radio and assign
  stations to the preset buttons.
- `http://<speaker-ip>:8181/status` shows what the bridge is doing.
- The bridge points the speaker at itself and pairs it automatically, so the
  physical preset buttons work. It starts itself at every boot.

Edit presets later from the `/stations` page, or in
`/mnt/nv/bose-bridge/bose-bridge.yaml` on the speaker (reloaded automatically).

## Optional: lock down SSH

`enable-ssh` leaves root SSH open with **no password** (anyone on your network
can log in). To set a root password:

```powershell
.\lock-ssh.ps1            # PowerShell
```
```sh
bash lock-ssh.sh          # Bash
```

It asks for a new password and sets it on the speaker; afterwards SSH requires
it. Keep it safe - there is no recovery other than a factory reset. The bridge
itself does not use SSH, so it keeps working either way.

To uninstall: `./install.sh --uninstall` (or `.\install.ps1 -Uninstall`).

MIT licensed.
