Enabling root SSH on the speaker
================================

The bridge needs root SSH to install itself on the SoundTouch 10. On stock
firmware (26.0.1 or older) SSH is off. `scripts/enable-ssh.sh` turns it on.

## TL;DR

```sh
export DEVICE_IP=192.168.1.50     # your speaker's IP (export it once)
bash scripts/enable-ssh.sh         # injects, reboots, verifies, offers to persist
```

`DEVICE_IP` is the shared variable for all the scripts here: once exported,
`install.sh` and `lock-ssh.sh` pick it up too, so you don't repeat the IP.
You can still pass the IP as an argument (`bash scripts/enable-ssh.sh 192.168.1.50`).

## How it works

The speaker runs some of its ETAP configuration URLs through a shell. A value
like

```
http://host;touch /tmp/remote_services;/etc/init.d/sshd start
```

therefore makes the speaker execute the trailing commands. The script puts that
injection into `margeServerUrl` and `envswitch boseurls`, then reboots. At boot
the speaker re-evaluates the URL, creates the SSH marker file and starts
dropbear. It then polls port 22, confirms a root login, and offers to persist.

It requires firmware **26.0.1 or older** (see the original repo for the
downgrade).

## The two markers (this is the key detail)

| File | Lifetime | Meaning |
|---|---|---|
| `/tmp/remote_services` | **this boot only** | `/tmp` is wiped on every reboot, so SSH enabled this way is lost on the next reboot. |
| `/mnt/nv/remote_services` | **persistent** | On NAND; survives reboots, so SSH stays on even after you restore the server URLs. |

So the injection + reboot gets you SSH *now*, but to keep it you must create the
persistent marker. The script does this for you:

- `--persist` creates it without asking; `--no-persist` skips it.
- `-y` / `--yes` assumes yes.
- With no flag, if you ran the script in a terminal it asks
  `Persist SSH across reboots? [y/N]`.

Because persistent SSH means root login survives every reboot, the script then
offers to set a root password (it runs `lock-ssh.sh` / `lock-ssh.ps1` for you).
Setting one is strongly recommended — see *Safety* below.

Equivalent manual commands (the last two lines of the workflow):

```sh
# log in
ssh -o HostKeyAlgorithms=+ssh-rsa root@$DEVICE_IP

# persist (run on the speaker, or over ssh as below)
ssh -o HostKeyAlgorithms=+ssh-rsa root@$DEVICE_IP 'touch /mnt/nv/remote_services'
```

## After enabling: restore the server URLs

Enabling leaves `margeServerUrl` and `boseurls` holding the injection string,
so the speaker is pointed at a bogus URL. Fix it one of two ways:

- **Install the bridge.** It self-configures on start and rewrites those URLs to
  point at itself — the injection string is overwritten. See the main README.
- **Manually.** Point the URLs at the bridge yourself with the ETAP commands in
  the README's *"Speaker configuration"* section.

Once `/mnt/nv/remote_services` exists, restoring the URLs does **not** turn SSH
back off.

## Safety

- **Reboot wipes presets if a marge account is set.** Rebooting while the
  speaker has a marge account can wipe the local presets (see
  `../memory/hazard-reboot-wipes-presets.md`). The script checks the speaker's
  local API (`:8090/info`) and warns before it reboots; abort with Ctrl-C if you
  don't want that. Recovery, if it happens, is to re-write the presets via
  `:8090/storePreset`.
- The script is idempotent: if port 22 is already open and a root login already
  works, it skips the injection and reboot entirely and goes straight to the
  (optional) persist step.
- **Root SSH is left open with no password.** On this firmware the `root`
  account has an empty password and `sshd` allows it, so anyone on the LAN can
  log in once SSH is enabled. This matters most once SSH is **persistent** (the
  open login then survives every reboot), so the script offers to set a password
  at that point. To lock it down yourself, set a root password with
  `scripts/lock-ssh.sh` (or `lock-ssh.ps1`): it remounts the rootfs read-write,
  runs `chpasswd` (password piped over stdin, never on a command line), and
  restores read-only. The change persists across reboots; the bridge does not
  use SSH, so it keeps working.
