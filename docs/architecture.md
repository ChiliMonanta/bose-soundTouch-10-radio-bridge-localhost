Architecture
============

Diagrams of the system and the call flow for each scenario. Rendered by GitHub
(Mermaid). Companion to [development.md](development.md) (endpoints, Mode B,
self-configuration).

## Contents

- [System context (C4)](#system-context-c4)
- [Containers (C4)](#containers-c4)
- [Scenario: enable SSH](#scenario-enable-ssh)
- [Scenario: install the bridge](#scenario-install-the-bridge)
- [Scenario: self-configuration and Mode B pairing](#scenario-self-configuration-and-mode-b-pairing)
- [Scenario: speaker boot (provisioning)](#scenario-speaker-boot-provisioning)
- [Scenario: press a preset button (playback)](#scenario-press-a-preset-button-playback)
- [Scenario: program a preset on the speaker (long press)](#scenario-program-a-preset-on-the-speaker-long-press)
- [Scenario: assign a station from the browser](#scenario-assign-a-station-from-the-browser)
- [Scenario: edit presets in the config file](#scenario-edit-presets-in-the-config-file)
- [Scenario: recover after a hard power-cycle](#scenario-recover-after-a-hard-power-cycle)

## System context (C4)

`bose-bridge` replaces the Bose cloud (shut down 2026-05-06) by running on the
speaker itself. Audio never passes through it; it only returns stream URLs.

```mermaid
C4Context
  title System context - bose-bridge

  Person(listener, "Listener", "Presses the preset buttons; assigns stations in a browser")
  System(bridge, "bose-bridge", "Runs on the speaker. Answers the 'cloud' endpoints the speaker still calls and returns stream URLs")
  System_Ext(fw, "SoundTouch 10 firmware", "The speaker's own daemons; resolve LOCAL_INTERNET_RADIO presets")
  System_Ext(radio, "Web radio servers", "Serve the actual audio streams")

  Rel(listener, fw, "Presses preset buttons")
  Rel(listener, bridge, "Assigns stations", "HTTP /stations")
  Rel(fw, bridge, "marge / bmx / orion", "HTTP (loopback)")
  Rel(fw, radio, "Fetches audio directly", "HTTP")

  UpdateLayoutConfig($c4ShapeInRow="2", $c4BoundaryInRow="1")
```

## Containers (C4)

Everything runs on the speaker. The bridge listens on `:8181`; it talks to the
speaker's own daemons over loopback.

```mermaid
C4Container
  title Containers - all on the SoundTouch 10

  Person(listener, "Listener", "")
  Person(installer, "Installer", "A PC over SSH (one time)")

  System_Boundary(spk, "SoundTouch 10 speaker") {
    Container(bridge, "bose-bridge", "Rust, :8181", "Emulates marge/bmx/orion; preset sync; self-config; /stations + /status")
    ContainerDb(cfg, "bose-bridge.yaml", "file", "Presets and settings")
    Container(boseapp, "BoseApp", "daemon, :8090", "Local API; preset recall; playback")
    Container(sts, "STSCertified", "daemon", "Cloud/marge client; reads the server URLs at startup")
    Container(etap, "CLIServer / ETAP", "daemon, :17000", "Configuration CLI")
  }

  System_Ext(radio, "Web radio servers", "")

  Rel(listener, boseapp, "Preset buttons")
  Rel(listener, bridge, "/stations, /status", "HTTP")
  Rel(installer, bridge, "Install, enable SSH", "SSH")

  Rel(boseapp, bridge, "marge / bmx / orion", "loopback")
  Rel(sts, bridge, "server URLs, marge", "loopback")
  Rel(bridge, cfg, "Reads / writes")
  Rel(bridge, boseapp, "storePreset, setMargeAccount", "loopback")
  Rel(bridge, etap, "self-config (getpdo / set)", "loopback")
  Rel(boseapp, radio, "Fetches audio", "HTTP")

  UpdateLayoutConfig($c4ShapeInRow="3", $c4BoundaryInRow="1")
```

## Scenario: enable SSH

One time, before installing. The speaker eval's some ETAP URLs in a shell, so a
crafted value runs commands at boot. See [enable-ssh.md](enable-ssh.md).

```mermaid
sequenceDiagram
  actor U as You (PC)
  participant E as ETAP (:17000)
  participant S as Speaker (boot)
  participant D as dropbear (sshd)

  U->>E: set margeServerUrl to the injection payload (touch marker, start sshd)
  U->>E: envswitch boseurls set "...(same injection)..." "..."
  U->>E: sys reboot
  Note over S: at boot the stored URL is evaluated in a shell
  S->>S: touch /tmp/remote_services
  S->>D: /etc/init.d/sshd start
  U->>D: ssh root@speaker (-o HostKeyAlgorithms=+ssh-rsa)
  U->>S: touch /mnt/nv/remote_services
  Note over S: persistent marker - SSH survives reboots<br/>(/tmp is wiped on each boot)
```

## Scenario: install the bridge

`install.sh` / `install.ps1` over SSH. Uploads use `cat >` (dropbear has no
scp/sftp server). Only the boot hook touches the read-only rootfs.

```mermaid
sequenceDiagram
  actor U as Installer (install.sh / .ps1)
  participant SSH as dropbear
  participant FS as /mnt/nv + /etc
  participant Sup as run.sh (supervisor)
  participant B as bose-bridge

  U->>SSH: preflight (uname, /mnt/nv writable, df)
  U->>FS: upload binary, config, run.sh, S99 hook (cat >)
  U->>SSH: validate: ./bose-bridge --version, --check -c config
  U->>FS: move into place, link /etc/rcS.d + /etc/rc5.d to S99bose-bridge
  U->>Sup: run.sh start
  Sup->>B: spawn (restart on crash, give up after 5)
  B-->>U: GET /healthz (ok)
  Note over B: on first start it self-configures and pairs (next diagram)
```

## Scenario: self-configuration and Mode B pairing

Runs on every bridge start, on-device. It points the speaker's URLs at the
bridge, activates them without a reboot, and pairs the speaker so the physical
buttons work. Guarded by a circuit breaker; see
[development.md](development.md#speaker-self-configuration-etap).

```mermaid
sequenceDiagram
  participant B as bose-bridge (start)
  participant E as ETAP (:17000)
  participant STS as STSCertified
  participant SH as shepherdd
  participant API as BoseApp (:8090)

  B->>E: getpdo CurrentSystemConfiguration
  alt URLs do not point at the bridge
    B->>B: GET /healthz (self) ok
    B->>E: set margeServerUrl / bmx / stats / swUpdate = http://127.0.0.1:8181/...
    B->>E: envswitch boseurls set ...
    B->>STS: kill (apply URLs, no reboot)
    SH->>STS: respawn
    Note over B: STSCertified clears presets on restart,<br/>so wait, then re-sync them
  end
  B->>API: GET /info (deviceID, margeAccountUUID)
  opt account is not this device's id
    B->>API: POST /setMargeAccount (accountId = deviceID)  [Mode B]
    API->>B: POST /account/{deviceID}/device/ (201)
    API->>B: GET /account/{deviceID}/full
    B-->>API: device with presets + LOCAL_INTERNET_RADIO source
    Note over API: account kept, presets synced to the account list
  end
```

## Scenario: speaker boot (provisioning)

What the speaker asks the bridge at every boot once configured and paired
(Mode B). This is what makes `LOCAL_INTERNET_RADIO` READY and loads the preset
buttons.

```mermaid
sequenceDiagram
  participant S as Speaker (boot)
  participant B as bose-bridge

  S->>B: POST /streaming/support/power_on
  S->>B: GET /bmx/registry/v1/services
  S->>B: GET /streaming/sourceproviders
  S->>B: GET /streaming/account/{deviceID}/full
  B-->>S: device + presets (soundcork layout) + Custom Stations source
  S->>B: GET /streaming/account/{deviceID}/device/{deviceID}/group/
  B-->>S: empty groups (no stereo pair)
  Note over S: account kept (device is listed),<br/>source READY, buttons loaded
```

## Scenario: press a preset button (playback)

The buttons recall from the account preset list (synced above). Audio is fetched
directly from the radio server.

```mermaid
sequenceDiagram
  actor U as Listener
  participant S as Speaker
  participant B as bose-bridge
  participant R as Web radio server

  U->>S: press preset button N
  S->>B: GET /core02/svc-bmx-adapter-orion/prod/orion/{base64url-json}
  B-->>S: BMX playback JSON { audio.streamUrl }
  S->>B: POST /streaming/account/{deviceID}/device/{deviceID}/recent (201)
  S->>R: GET stream URL
  R-->>S: audio stream
  Note over S,B: audio never passes through the bridge
```

## Scenario: program a preset on the speaker (long press)

Storing the currently playing station onto a button, done on the speaker itself.
With the Mode B account set, the speaker pushes the new preset to the bridge.

```mermaid
sequenceDiagram
  actor U as Listener
  participant S as Speaker
  participant B as bose-bridge

  U->>S: play a station (a preset, or from the app)
  U->>S: long-press preset button N
  Note over S: stores the now-playing item into preset N
  S->>B: PUT /streaming/account/{deviceID}/device/{deviceID}/preset/N
  B-->>S: 200
  Note over S,B: a short press now recalls it (playback diagram).<br/>The config file stays the source of truth and will<br/>re-assert its presets at the next boot/sync.
```

## Scenario: assign a station from the browser

The `/stations` page. Search runs in the browser (Radio Browser is CORS-friendly);
only the final assignment hits the bridge.

```mermaid
sequenceDiagram
  actor U as Listener (browser)
  participant UI as /stations page
  participant B as bose-bridge
  participant RB as Radio Browser (web)
  participant Y as bose-bridge.yaml
  participant API as BoseApp (:8090)

  U->>UI: search "rock"
  UI->>RB: GET /json/stations/search
  RB-->>UI: matching stations
  U->>UI: assign to button N
  UI->>B: POST /api/preset { slot, name, url }
  B->>Y: rewrite only the presets: block
  B->>B: config watcher reloads
  B->>API: POST /storePreset (changed slot)
  Note over API: with the Mode B account set, the speaker<br/>also PUTs the preset back to the bridge
```

## Scenario: edit presets in the config file

The other way to change presets: edit `bose-bridge.yaml` on the speaker. The
bridge re-reads it within ~5 s and pushes only the changed slots.

```mermaid
sequenceDiagram
  actor U as You (ssh / vi)
  participant Y as bose-bridge.yaml
  participant B as bose-bridge
  participant API as BoseApp (:8090)

  U->>Y: edit the presets: block
  loop every ~5 s
    B->>Y: check mtime
  end
  B->>Y: reload
  Note over B: an invalid file is ignored, the previous config stays active
  B->>API: GET /presets (compare)
  B->>API: POST /storePreset (changed slots only)
  Note over API: Mode B: the speaker also loads these from /full at the next boot
```

## Scenario: recover after a hard power-cycle

Pulling the plug: the account and source persist, but the speaker can provision
before the bridge is up, so the account preset list is not synced and the
buttons go quiet. The bridge's auto-pairing fixes this on its own.

```mermaid
sequenceDiagram
  participant S as Speaker (cold boot)
  participant B as bose-bridge (boot hook)
  participant API as BoseApp (:8090)

  Note over S,B: at a cold boot the speaker may provision before the bridge listens
  S->>B: GET /account/{deviceID}/full  (bridge not up yet)
  Note over S: account + source persist, but the preset list is empty
  B->>B: starts via the boot hook, waits for ETAP
  B->>API: GET /info (deviceID, account)
  B->>API: POST /setMargeAccount (re-pair, forces a /full re-sync)
  API->>B: GET /account/{deviceID}/full
  B-->>API: device + presets
  Note over API: preset buttons populated again - no manual step
```
