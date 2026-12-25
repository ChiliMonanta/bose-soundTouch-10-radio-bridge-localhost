# Installation

Access to the speaker is via SSH (root). Run from the dev container (or any
machine with `bash` + `ssh`) after building:

```sh
sh scripts/build.sh                         # produces dist/bose-bridge-armv7
bash scripts/install.sh <speaker-ip>        # install or update
bash scripts/install.sh --uninstall <speaker-ip>
```

Old dropbear servers may need e.g. `-o HostKeyAlgorithms=+ssh-rsa -o PubkeyAcceptedAlgorithms=+ssh-rsa`.
Files are transferred with `ssh ... cat`, so no scp/sftp server is needed on the speaker.

Tested end-to-end against a simulated speaker (Debian container with sshd);
**not yet on a real SoundTouch**.

## Layout

```
/etc/init.d/S99bose-bridge             boot hook (only rootfs change, ~25 lines)
/etc/rcS.d, /etc/rc5.d/S99bose-bridge  symlinks, if those directories exist
/mnt/nv/bose-bridge/bose-bridge        binary
/mnt/nv/bose-bridge/bose-bridge.yaml   config (reloaded automatically)
/mnt/nv/bose-bridge/run.sh             supervisor
/mnt/nv/bose-bridge/run.env            optional supervisor overrides
/mnt/nv/bose-bridge/FAILED             written only when the supervisor gives up
/tmp/bose-bridge/bose-bridge.log       live log (RAM, rotated at 256 KB)
```

Why init and not Shepherd: a broken init hook can only affect the bridge,
while a wrong `/mnt/nv/shepherd` override could stop Bose's own daemons
(including the CLI on port 17000). Shepherd can be revisited once its
override semantics are known.

The hook starts `run.sh` in the background (waiting up to 60 s for `/mnt/nv`)
and never blocks boot. To disable the bridge without touching rootfs, rename
`/mnt/nv/bose-bridge`. The rootfs is remounted read-write only while the hook
is written and set back to read-only afterwards. It exists only in the active
Ping/Pong slot; re-run the installer after a firmware update.

## What install.sh does

1. Preflight: `/mnt/nv` exists and is writable, free space.
2. Uploads binary, config, `run.sh` as `*.new`.
3. Runs `bose-bridge.new --version` on the speaker: catches wrong
   architecture or a `noexec` mount before anything is replaced.
4. Validates the config (`--check`). An existing config on the speaker is
   kept unless `--force-config`. An invalid config aborts with nothing changed.
5. Swaps files into place, installs the boot hook if changed, starts,
   prints status and checks `/healthz`.

## Supervisor (run.sh)

```sh
sh /mnt/nv/bose-bridge/run.sh status      # running? gave up? last log lines
sh /mnt/nv/bose-bridge/run.sh log [-f|N]  # live log
sh /mnt/nv/bose-bridge/run.sh restart
sh /mnt/nv/bose-bridge/run.sh reset       # clear FAILED and start again
```

Restart policy:

- When bose-bridge exits it is restarted after 5, 10, 20, 40, 60 s.
- After **5 restarts in a row** it **gives up**: no endless loop. It writes
  `/mnt/nv/bose-bridge/FAILED` (time, exit code, last 50 log lines; survives
  reboot) and stops. `status` shows it; `reset` starts again.
- A run that lasted at least 5 minutes resets the counter, so a rare crash
  after days of uptime does not count towards the limit.
- Each boot starts with a fresh counter (so at most 6 attempts per boot).
  The previous report is kept as `FAILED.prev`.

Override in `/mnt/nv/bose-bridge/run.env`, e.g.:

```sh
MAX_RESTARTS=3
BACKOFF_SECS="10 30 60"
STABLE_SECS=600
```

## Known facts (firmware analysis)

- Kernel cmdline: `root=ubi0:rootfs ro`, `ubi.mtd=8`, `rootfstype=ubifs`, `init=/init`.
- MTD: Kernel-Ping/Pong (mtd6/7), File-System-Ping/Pong (mtd8/9, 96 MB),
  Persistant-Storage (mtd10, 38 MB), Update-Staging (mtd11).
- Supervisor `/opt/Bose/shepherdd`, configs `/opt/Bose/etc/Shepherd-*.xml`,
  override directory `/mnt/nv/shepherd/` (semantics unknown).
- Ports in use: 80, 8080, 8090, 8091, 17000, 17008.

## Verified on the real speaker

Confirmed on 2026-12-23 by deploying an early build (same supervisor +
boot-hook pattern as the bridge) to `/mnt/nv` and rebooting:

- **`/mnt/nv` is `ubifs rw,relatime`, not `noexec`** — the ARMv7 static musl
  soft-float binary runs from it. ~30 MB free of 32 MB.
- **The boot hook auto-starts the service.** `/etc/init.d/S99*` linked into
  `/etc/rcS.d` and `/etc/rc5.d` ran after a real reboot (service back ~75 s
  after `reboot`, fresh uptime). So the rc mechanism is `/etc/rc*.d`.
- **The supervisor restarts the child on exit** and counts towards the
  crash-loop limit as designed (`restart 1/5 in 5s` in the log).
- **SSH:** root login over dropbear works; `-o HostKeyAlgorithms=+ssh-rsa` plus
  `-o StrictHostKeyChecking=accept-new` connects without a prompt, and the host
  key is stable across reboots.
- RAM: ~120 MB total, ~12-13 MB free, no swap — tight but fine for the bridge's
  few-hundred-KB RSS.
- **`margeServerUrl` accepts a `127.0.0.1` loopback value.** Setting it over
  ETAP returned `OK` and `getpdo` stored it verbatim (then restored exactly).
  So on-device self-configuration can point the speaker at the loopback bridge.
  ETAP is reachable without `nc`: bash `exec 3<>/dev/tcp/<ip>/17000`.

## Still to verify on the real speaker

1. That the speaker actually **reaches** a bridge at `127.0.0.1:8181` at runtime
   (after a reboot) — the ETAP setting is accepted (above), but a functional
   end-to-end play through the loopback bridge is not proven yet; it needs the
   bridge installed on-device. Fall back to `<speaker-ip>:8181` if loopback
   does not work at runtime.
