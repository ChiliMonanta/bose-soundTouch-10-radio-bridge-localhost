#!/usr/bin/env bash
# Install, update or uninstall bose-bridge on a SoundTouch speaker over SSH.
#
#   scripts/install.sh [options] <speaker-host>
#
# Layout on the speaker:
#   /mnt/nv/bose-bridge/bose-bridge        binary
#   /mnt/nv/bose-bridge/bose-bridge.yaml   config (kept on update unless --force-config)
#   /mnt/nv/bose-bridge/run.sh             supervisor with restart limit
#   /etc/init.d/S99bose-bridge             tiny boot hook (only rootfs change)
#
# Safe to re-run: updates the binary/run.sh, keeps the speaker's config.
set -euo pipefail

usage() {
    cat <<EOF
Usage: $0 [options] <speaker-host>

Options:
  -u, --user USER        SSH user (default: root)
  -p, --port PORT        SSH port (default: 22)
  -o, --ssh-opt OPT      extra ssh -o option, repeatable
                         (e.g. -o HostKeyAlgorithms=+ssh-rsa)
  -b, --binary FILE      binary to install (default: dist/bose-bridge-armv7)
  -c, --config FILE      config to install (default: config/bose-bridge.yaml)
      --force-config     overwrite the config already on the speaker
      --no-hook          do not install the boot hook (no rootfs change)
      --uninstall        stop and remove everything
      --keep-config      with --uninstall: keep bose-bridge.yaml
  -h, --help             this help
EOF
}

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$SCRIPT_DIR/.." && pwd)
# Pick a file from the repo layout, else from next to this script (the flat
# layout of a release zip).
pick() { if [ -f "$1" ]; then printf '%s' "$1"; else printf '%s' "$2"; fi; }
USER_NAME=root
PORT=22
BINARY=$(pick "$ROOT/dist/bose-bridge-armv7" "$SCRIPT_DIR/bose-bridge-armv7")
CONFIG=$(pick "$ROOT/config/bose-bridge.yaml" "$SCRIPT_DIR/bose-bridge.yaml")
RUNSH=$(pick "$ROOT/deploy/run.sh" "$SCRIPT_DIR/run.sh")
HOOKFILE=$(pick "$ROOT/deploy/S99bose-bridge" "$SCRIPT_DIR/S99bose-bridge")
FORCE_CONFIG=0
HOOK=1
UNINSTALL=0
KEEP_CONFIG=0
EXTRA_OPTS=()
HOST=${DEVICE_IP:-}   # export DEVICE_IP to set the speaker once for all scripts

while [ $# -gt 0 ]; do
    case "$1" in
        -u | --user) USER_NAME=$2; shift ;;
        -p | --port) PORT=$2; shift ;;
        -o | --ssh-opt) EXTRA_OPTS+=(-o "$2"); shift ;;
        -b | --binary) BINARY=$2; shift ;;
        -c | --config) CONFIG=$2; shift ;;
        --force-config) FORCE_CONFIG=1 ;;
        --no-hook) HOOK=0 ;;
        --uninstall) UNINSTALL=1 ;;
        --keep-config) KEEP_CONFIG=1 ;;
        -h | --help) usage; exit 0 ;;
        -*) echo "unknown option: $1" >&2; usage; exit 2 ;;
        *) HOST=$1 ;;
    esac
    shift
done
[ -n "$HOST" ] || { usage; exit 2; }

DEST=/mnt/nv/bose-bridge
# The speaker's old dropbear only offers ssh-rsa host keys and accepts ssh-rsa
# pubkey auth, both disabled by default in modern OpenSSH; +ssh-rsa re-enables
# them (mirrors install.ps1). accept-new adds the host key on first connect
# without an interactive prompt. User -o options come last and can override.
SSH_OPTS=(-p "$PORT" -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new \
    -o HostKeyAlgorithms=+ssh-rsa -o PubkeyAcceptedAlgorithms=+ssh-rsa "${EXTRA_OPTS[@]}")
# Reuse one SSH connection (one password prompt). Not supported by Windows ssh.
case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) ;;
    *) SSH_OPTS+=(-o ControlMaster=auto -o ControlPersist=60
        -o "ControlPath=${TMPDIR:-/tmp}/bose-bridge-ssh-%r@%h:%p") ;;
esac

remote() { ssh "${SSH_OPTS[@]}" "$USER_NAME@$HOST" "$@"; }

# Runs a script on the speaker; $1 = variable assignments prepended to it.
remote_script() {
    { printf '%s\n' "$1"; cat; } | remote sh -s
}

# Upload via cat: works with dropbear (no sftp/scp server needed).
upload() { remote "cat > '$2'" < "$1"; }

# Shared remote helpers: make rootfs writable only while needed.
RW_HELPERS='
REMOUNTED=0
rootfs_rw() {
    if touch /etc/init.d/.bose-bridge-w 2>/dev/null; then
        rm -f /etc/init.d/.bose-bridge-w
    else
        echo "remounting / read-write"
        mount -o remount,rw / || { echo "ERROR: cannot remount / rw"; exit 1; }
        REMOUNTED=1
    fi
}
rootfs_restore() {
    sync
    if [ "$REMOUNTED" = 1 ]; then
        mount -o remount,ro / && echo "remounted / read-only"
        REMOUNTED=0
    fi
}
trap rootfs_restore EXIT
'

if [ "$UNINSTALL" = 1 ]; then
    echo "== Uninstalling bose-bridge from $HOST"
    remote_script "DEST=$DEST; KEEP_CONFIG=$KEEP_CONFIG
$RW_HELPERS" <<'EOF'
set -e
[ -f "$DEST/run.sh" ] && sh "$DEST/run.sh" stop || true
if ls /etc/init.d/S99bose-bridge /etc/rc*.d/S99bose-bridge >/dev/null 2>&1; then
    rootfs_rw
    rm -f /etc/init.d/S99bose-bridge /etc/rc*.d/S99bose-bridge
    echo "removed boot hook"
    rootfs_restore
fi
if [ "$KEEP_CONFIG" = 1 ]; then
    for f in "$DEST"/* "$DEST"/.[!.]*; do
        [ -e "$f" ] && [ "${f##*/}" != bose-bridge.yaml ] && rm -rf "$f"
    done
    echo "removed $DEST (kept bose-bridge.yaml)"
else
    rm -rf "$DEST"
    echo "removed $DEST"
fi
rm -rf /tmp/bose-bridge
EOF
    echo
    echo "Done. Note: the speaker's margeServerUrl/bmxRegistryUrl still point at the bridge."
    exit 0
fi

for f in "$BINARY" "$CONFIG" "$RUNSH" "$HOOKFILE"; do
    [ -f "$f" ] || { echo "missing $f (build first: sh scripts/build.sh)" >&2; exit 1; }
done

echo "== Preflight on $HOST"
remote_script "DEST=$DEST" <<'EOF'
set -e
echo "system: $(uname -srm)"
[ -d /mnt/nv ] || { echo "ERROR: /mnt/nv does not exist"; exit 1; }
mkdir -p "$DEST"
touch "$DEST/.w" && rm -f "$DEST/.w" || { echo "ERROR: $DEST is not writable"; exit 1; }
echo "mount: $(grep ' /mnt/nv ' /proc/mounts || echo '?')"
# NF-2 = Available: robust even when busybox wraps a long filesystem name
# onto its own line (verified on the speaker: ubi1:persistent_volume does).
df -k /mnt/nv | awk 'END { print "free on /mnt/nv: " $(NF-2) " KB" }'
EOF

echo "== Uploading"
upload "$BINARY" "$DEST/bose-bridge.new"
upload "$CONFIG" "$DEST/bose-bridge.yaml.new"
upload "$RUNSH" "$DEST/run.sh.new"
[ "$HOOK" = 1 ] && upload "$HOOKFILE" /tmp/S99bose-bridge.new
echo "ok"

echo "== Activating"
remote_script "DEST=$DEST; FORCE_CONFIG=$FORCE_CONFIG; HOOK=$HOOK
$RW_HELPERS" <<'EOF'
set -e
cd "$DEST"
chmod 755 bose-bridge.new
if ! ver=$(./bose-bridge.new --version 2>&1); then
    echo "ERROR: the binary does not run on this device: $ver"
    echo "       (wrong architecture, or /mnt/nv mounted noexec)"
    rm -f bose-bridge.new bose-bridge.yaml.new run.sh.new
    exit 1
fi
echo "binary: $ver"

if [ -f bose-bridge.yaml ] && [ "$FORCE_CONFIG" != 1 ]; then
    rm -f bose-bridge.yaml.new
    cfg=bose-bridge.yaml
    echo "config: keeping existing bose-bridge.yaml (use --force-config to replace)"
else
    cfg=bose-bridge.yaml.new
fi
# Validate before anything is replaced, so a bad config never lands.
if ! ./bose-bridge.new --check -c "$cfg" >/dev/null; then
    echo "ERROR: config is invalid (see above); nothing changed on the speaker"
    rm -f bose-bridge.new run.sh.new bose-bridge.yaml.new
    exit 1
fi
if [ "$cfg" = bose-bridge.yaml.new ]; then
    mv -f bose-bridge.yaml.new bose-bridge.yaml
    echo "config: installed bose-bridge.yaml"
fi

[ -f run.sh ] && sh run.sh stop >/dev/null 2>&1 || true
mv -f bose-bridge.new bose-bridge
mv -f run.sh.new run.sh
chmod 755 run.sh

if [ "$HOOK" = 1 ]; then
    if cmp -s /tmp/S99bose-bridge.new /etc/init.d/S99bose-bridge 2>/dev/null; then
        echo "boot hook: up to date"
    else
        rootfs_rw
        cp /tmp/S99bose-bridge.new /etc/init.d/S99bose-bridge
        chmod 755 /etc/init.d/S99bose-bridge
        for d in /etc/rcS.d /etc/rc5.d; do
            [ -d "$d" ] && ln -sf ../init.d/S99bose-bridge "$d/S99bose-bridge" \
                && echo "boot hook: linked $d/S99bose-bridge"
        done
        rootfs_restore
        echo "boot hook: installed /etc/init.d/S99bose-bridge"
    fi
    rm -f /tmp/S99bose-bridge.new
fi

sh run.sh start
sleep 3
echo
sh run.sh status || true

port=$(sed -n 's/^listen:[^:]*:\([0-9][0-9]*\).*/\1/p' bose-bridge.yaml)
port=${port:-8181}
if command -v wget >/dev/null 2>&1; then
    if wget -q -O - "http://127.0.0.1:$port/healthz" 2>/dev/null | grep -q ok; then
        echo
        echo "healthz on port $port: ok"
    else
        echo
        echo "WARNING: healthz on port $port did not answer"
    fi
fi
EOF

echo
echo "Installed. Useful commands on the speaker:"
echo "  sh $DEST/run.sh status | log [-f] | restart | reset"
echo "  vi $DEST/bose-bridge.yaml   (reloaded automatically)"
