#!/usr/bin/env bash
# Enable (and optionally persist) root SSH on a SoundTouch 10 speaker.
#
#   export DEVICE_IP=192.168.1.50      # the speaker's IP (export it once)
#   scripts/enable-ssh.sh               # ...then the script drives itself
#
# How it works (firmware 26.0.1 or older): the speaker passes some ETAP
# configuration URLs through a shell, so a value like
#   http://host;touch /tmp/remote_services;/etc/init.d/sshd start
# makes it run those commands. We put the injection into margeServerUrl and
# `envswitch boseurls`, reboot, and at boot the speaker re-evaluates the URL,
# creates the SSH marker and starts dropbear. Then you can log in as root.
#
# Two markers, two lifetimes:
#   /tmp/remote_services       enables SSH for THIS boot only (/tmp is wiped
#                              on every reboot).
#   /mnt/nv/remote_services    persistent: survives reboots, so SSH stays on
#                              even after you restore the server URLs. This
#                              script offers to create it for you once SSH is
#                              up (see --persist / the prompt at the end).
#
# NOTE: this leaves margeServerUrl / boseurls holding the injection string.
# Restore them afterwards -- the bridge does it itself via self-config, or point
# the URLs at the bridge manually (README "Speaker configuration"). A reboot
# with a marge account set can wipe
# the local presets (docs: hazard-reboot-wipes-presets); the script warns if
# it detects one.
#
# Options:
#   --persist / --no-persist   create (or skip) /mnt/nv/remote_services without
#                              asking. Default: ask, if run in a terminal.
#   -y, --yes                  assume "yes" to all prompts (implies --persist).
#   --srv URL                  carrier base URL for the injection
#                              (default: http://127.0.0.1:8081; only a carrier,
#                              it does not need to resolve).
#   --delay N                  seconds between ETAP commands (default: 7).
#   --wait N                   seconds to wait for the speaker to come back
#                              after reboot (default: 240).
#   -h, --help                 this help.
set -euo pipefail

usage() { sed -n '2,/^set -euo/{/^set -euo/d;s/^# \{0,1\}//;p}' "$0"; }

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
DEVICE_IP="${DEVICE_IP:-}"
SRV="http://127.0.0.1:8081"
ETAP_DELAY=7
WAIT=240
PERSIST=ask          # ask | yes | no
ASSUME_YES=0

while [ $# -gt 0 ]; do
    case "$1" in
        --persist)    PERSIST=yes ;;
        --no-persist) PERSIST=no ;;
        -y | --yes)   ASSUME_YES=1; [ "$PERSIST" = ask ] && PERSIST=yes ;;
        --srv)        SRV=$2; shift ;;
        --delay)      ETAP_DELAY=$2; shift ;;
        --wait)       WAIT=$2; shift ;;
        -h | --help)  usage; exit 0 ;;
        -*)           echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
        *)            DEVICE_IP=$1 ;;   # positional IP overrides $DEVICE_IP
    esac
    shift
done

if [ -z "$DEVICE_IP" ]; then
    echo "ERROR: no speaker IP. Export it first, e.g.:" >&2
    echo "    export DEVICE_IP=192.168.1.50" >&2
    echo "    scripts/enable-ssh.sh" >&2
    echo "(or pass it as an argument: scripts/enable-ssh.sh 192.168.1.50)" >&2
    exit 2
fi

SSH_OPTS=(-o HostKeyAlgorithms=+ssh-rsa -o PubkeyAcceptedAlgorithms=+ssh-rsa
    -o StrictHostKeyChecking=accept-new -o ConnectTimeout=10)

say() { printf '\n== %s\n' "$*"; }

# Open TCP to a port on the speaker; 0 = reachable. Uses bash /dev/tcp so no
# nc is needed (works from Windows git-bash too).
can_connect() {
    (exec 3<>"/dev/tcp/$DEVICE_IP/$1") 2>/dev/null && exec 3<&- 3>&- && return 0
    return 1
}

# Send ETAP (port 17000) commands, one per argument, over one connection with a
# delay between them. Tolerant: the final `sys reboot` drops the connection.
etap_send() {
    exec 3<>"/dev/tcp/$DEVICE_IP/17000" 2>/dev/null \
        || { echo "ERROR: cannot reach ETAP on $DEVICE_IP:17000" >&2; return 1; }
    local cmd
    for cmd in "$@"; do
        printf '%s\r\n' "$cmd" >&3 2>/dev/null || true
        sleep "$ETAP_DELAY"
    done
    exec 3<&- 3>&- 2>/dev/null || true
}

ssh_speaker() { ssh "${SSH_OPTS[@]}" "root@$DEVICE_IP" "$@"; }

# After persisting SSH, offer to set a root password. Persistent SSH + the
# firmware's empty root password = an open root login that survives every reboot,
# so this is where a password actually matters. Delegates to lock-ssh.sh (shipped
# alongside) so the chpasswd/remount logic lives in one place.
offer_password() {
    local lock="$SCRIPT_DIR/lock-ssh.sh"
    echo
    echo "SSH is now PERSISTENT, and root still has NO password -- anyone on your"
    echo "network can log in as root. Setting a root password is strongly recommended."
    if [ ! -f "$lock" ]; then
        echo "Set one with:  DEVICE_IP=$DEVICE_IP bash scripts/lock-ssh.sh"
        return
    fi
    if [ "$ASSUME_YES" = 1 ]; then
        if [ -n "${BRIDGE_SSH_PASSWORD:-}" ]; then
            DEVICE_IP="$DEVICE_IP" bash "$lock" "$DEVICE_IP"
        else
            echo "Set one now with:  DEVICE_IP=$DEVICE_IP bash \"$lock\""
        fi
        return
    fi
    if [ -e /dev/tty ]; then
        printf 'Set a root SSH password now? [y/N] '
        read -r pw_ans < /dev/tty || pw_ans=
        case "$pw_ans" in
            y | Y | yes | YES) DEVICE_IP="$DEVICE_IP" bash "$lock" "$DEVICE_IP" ;;
            *) echo "Skipped. Set one later with:  DEVICE_IP=$DEVICE_IP bash \"$lock\"" ;;
        esac
    else
        echo "Set one with:  DEVICE_IP=$DEVICE_IP bash \"$lock\""
    fi
}

say "Target speaker: $DEVICE_IP"
if can_connect 22; then
    echo "Port 22 is ALREADY open -- SSH may already be enabled."
    if ssh_speaker 'echo ok' >/dev/null 2>&1; then
        echo "Confirmed: root SSH already works. Skipping the injection/reboot."
        SKIP_ENABLE=1
    fi
fi

# Warn (don't block) if a marge account is set: the reboot below could wipe the
# local presets. :8090 is the speaker's local API, reachable over the LAN.
if [ -z "${SKIP_ENABLE:-}" ] && command -v wget >/dev/null 2>&1; then
    acct=$(wget -qO- "http://$DEVICE_IP:8090/info" 2>/dev/null \
        | sed -n 's|.*<margeAccountUUID>\(.*\)</margeAccountUUID>.*|\1|p' || true)
    if [ -n "${acct:-}" ]; then
        echo
        echo "!! WARNING: a marge account is set ($acct)."
        echo "   The reboot below can wipe the local presets (see"
        echo "   docs/enable-ssh.md / hazard-reboot-wipes-presets). Ctrl-C to abort."
        [ "$ASSUME_YES" = 1 ] || { sleep 5; }
    fi
fi

if [ -z "${SKIP_ENABLE:-}" ]; then
    INJ="${SRV};touch /tmp/remote_services;/etc/init.d/sshd start"

    say "Injecting the SSH-enable payload over ETAP and rebooting"
    echo "   margeServerUrl / boseurls <- $INJ"
    etap_send \
        "sys configuration margeServerUrl \"$INJ\"" \
        "envswitch boseurls set \"$INJ\" \"$SRV/updates/soundtouch\"" \
        "sys reboot"
    echo "   sent; the speaker is rebooting."

    say "Waiting for the speaker to come back (up to ${WAIT}s)"
    sleep 20                       # let it actually go down first
    deadline=$(( $(date +%s) + WAIT ))
    until can_connect 22; do
        if [ "$(date +%s)" -ge "$deadline" ]; then
            echo "ERROR: port 22 did not open within ${WAIT}s." >&2
            echo "       Give it longer, then: ssh ${SSH_OPTS[*]} root@$DEVICE_IP" >&2
            exit 1
        fi
        printf '.'; sleep 3
    done
    echo " port 22 is open."
fi

say "Verifying root SSH"
if ssh_speaker 'echo "login ok: $(uname -srm)"'; then
    :
else
    echo "ERROR: port 22 is open but the SSH login failed." >&2
    echo "       Try manually: ssh ${SSH_OPTS[*]} root@$DEVICE_IP" >&2
    exit 1
fi

# --- Persist across reboots -------------------------------------------------
# SSH as enabled above lasts only until the next reboot (the injection re-fires
# each boot only while margeServerUrl holds it). /mnt/nv/remote_services makes
# it permanent and independent of the URLs.
do_persist=0
case "$PERSIST" in
    yes) do_persist=1 ;;
    no)  do_persist=0 ;;
    ask)
        if [ -e /dev/tty ]; then
            printf '\nPersist SSH across reboots (touch /mnt/nv/remote_services)? [y/N] '
            read -r ans < /dev/tty || ans=
            case "$ans" in y | Y | yes | YES) do_persist=1 ;; esac
        else
            echo
            echo "Not a terminal; not persisting. To persist later, run with --persist, or:"
            echo "    ssh ${SSH_OPTS[*]} root@$DEVICE_IP 'touch /mnt/nv/remote_services'"
        fi
        ;;
esac

if [ "$do_persist" = 1 ]; then
    say "Persisting SSH (/mnt/nv/remote_services)"
    if ssh_speaker 'touch /mnt/nv/remote_services && echo "persisted: /mnt/nv/remote_services"'; then
        echo "SSH will now stay enabled across reboots."
        offer_password
    else
        echo "WARNING: could not create /mnt/nv/remote_services." >&2
    fi
fi

# --- What to do next --------------------------------------------------------
cat <<EOF

== Done. SSH is enabled on $DEVICE_IP.

Log in:
    ssh -o HostKeyAlgorithms=+ssh-rsa root@$DEVICE_IP

Persist across reboots (if you didn't above; /tmp is wiped on each boot):
    ssh -o HostKeyAlgorithms=+ssh-rsa root@$DEVICE_IP 'touch /mnt/nv/remote_services'

Lock down root login (root has NO password by default):
    DEVICE_IP=$DEVICE_IP bash "$SCRIPT_DIR/lock-ssh.sh"

Restore the server URLs (margeServerUrl / boseurls still hold the injection):
  - the bridge fixes them itself via self-config once installed, or
  - point them at the bridge manually (README "Speaker configuration").
EOF
