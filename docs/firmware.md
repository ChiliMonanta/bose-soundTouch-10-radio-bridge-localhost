Firmware: getting onto 26.0.1
=============================

The bridge is installed by sending the speaker a few **ETAP** configuration
commands (`sys configuration margeServerUrl`, `bmxRegistryUrl`, …). Bose **locked
those settings on later firmware**, so the speaker has to be on firmware
**26.0.1 or older** before `enable-ssh.sh` / `install.sh` can do their job. If
your speaker is newer, you flash it back down first.

> ⚠️ **Flashing firmware can brick the speaker.** Bose no longer offers an
> official rollback, the older image comes from a community archive, and an
> interrupted flash or a wrong-model image can leave the speaker unbootable. Do
> this at your own risk, on a speaker you can afford to lose, and make sure the
> image matches your exact model/variant. If you're already on 26.0.1 or older,
> you don't need any of this.

## Developed and tested on

This project was developed and verified on a **SoundTouch 10** reporting:

| Field | Value |
|---|---|
| Firmware | `26.0.1.46256.3990103` (`epdbuild.trunk.hepdswbld04.2020-08-02T22:43:32`) |
| Product / module | SoundTouch 10 · `sm2` |
| Variant | `rhino` |

Any firmware **26.0.1 or older** should work; the ETAP lock is what matters, not
the exact build.

## Up or down, it's the same flash

There is **no separate "downgrade" procedure**. The speaker has one update
mechanism and it installs whatever `Update.stu` you hand it, so going *down* to
26.0.1 is the exact same operation as a normal update — the only difference is
which image file you feed it. (That is also why you need an archived image: Bose
never shipped a rollback, and the cloud update that used to supply the file is
gone.) The steps below are Bose's ordinary SoundTouch 10 update procedure.

## Getting the firmware image

Firmware images are archived here (community mirror, *not* official):

- Archive listing (ST10):
  <https://archive.org/download/bose-soundtouch-software-and-firmware/Firmware/2015-2020_Bluetooth/Bluetooth_ST10/>
- The 26.0.1 image is `Bluetooth_ST10_Update_ti_26.00.01.46256.3990103.rhino.sm2.zip`
  (~70 MB). Unpack it and use the `Update.stu` file inside.

Pick the `…rhino.sm2…` image — that is the SoundTouch 10. Do not flash another
model's image.

## Flashing

### The normal way — USB drive into the service connector

1. Copy `Update.stu` to the **root of a blank USB drive** (FAT32). **Leave the
   filename as-is — do not rename it.**
2. Insert the drive into the **SERVICE connector** on the back of the speaker.
3. Power-cycle the speaker. It detects the file and updates itself — **wait for
   it to finish; do not interrupt it or pull power** mid-update.

### Or drive it from a computer's browser

The speaker also serves an update page over its USB connection:

1. Connect the speaker to the computer over USB.
2. Confirm the USB CDC-Ethernet device appears (Linux `dmesg` shows something
   like `idVendor=05a7, idProduct=0921 … cdc_ether`).
3. Get an address on that interface: `sudo dhclient <usb_iface>` (the name
   varies, e.g. `enx…`), then check `ping -c 3 203.0.113.1`.
4. Open **`http://203.0.113.1:17008/update.html`** in a browser, pick
   `Update.stu`, and start the update.

### If the speaker refuses the file (forced flash)

If a normal update won't take, the sister repo documents a recovery-style flash
with the button combos. Treat it as a fallback and cross-check against your
model before trying it:

1. Factory reset: hold **preset 1 + volume down (−)** for ~10 s; confirm the
   Wi-Fi LED is **amber**, then unplug power.
2. With the drive (or an OTG adapter) in the service port, hold **Bluetooth/Aux
   + volume down (−)** and plug power back in.
3. Keep holding until the LEDs start scrolling/blinking (~5 s); wait for it to
   finish.

## After flashing

Check the version — **Settings → About** in the SoundTouch app, or the
`<softwareVersion>` in `http://<speaker-ip>:8090/info`. Once it reads 26.0.1 (or
older), continue with [enable-ssh.md](enable-ssh.md) and the install steps in the
[README](../README.md).

## Sources

- The USB / `http://203.0.113.1:17008/update.html` mechanism is Bose's own,
  documented for the SoundTouch 10 (drive into the service connector, copy the
  update file unrenamed, power-cycle):
  <https://support.bose.com/s/article/soundtouch-10-updating-the-software-or-firmware-of-your-product>.
  Bose only ever documents *updating* — "downgrading" is the same mechanism with
  an older image.
- The on-device specifics (service port, USB CDC-Ethernet, the button fallback)
  are condensed from the sister project's README, section 8:
  <https://github.com/ChiliMonanta/bose-soundTouch-10-radio-bridge>.
- Old firmware images (community archive, not official):
  <https://archive.org/download/bose-soundtouch-software-and-firmware/Firmware/2015-2020_Bluetooth/Bluetooth_ST10/>.
