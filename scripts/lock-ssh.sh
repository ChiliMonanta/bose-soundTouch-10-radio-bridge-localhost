#!/usr/bin/env bash
# Set a root SSH password on the speaker, to lock down the OPEN (empty-password)
# root login that enable-ssh leaves behind. Run once, after enabling SSH.
#
#   export DEVICE_IP=192.168.1.50
#   bash lock-ssh.sh
#
# It prompts for a new password (hidden), then over SSH: remounts / read-write,
# runs chpasswd, syncs and remounts / read-only. The password is piped to the
# speaker on stdin, so it never appears on a command line or in `ps`. The change
# persists across reboots (same writable rootfs the boot hook uses).
#
# After this, SSH requires the password:  ssh -o HostKeyAlgorithms=+ssh-rsa root@<ip>
# The bridge keeps working; it does not use SSH.
#
# To set it non-interactively (e.g. CI), export BRIDGE_SSH_PASSWORD instead.
set -euo pipefail

DEVICE_IP="${DEVICE_IP:-${1:-}}"
if [ -z "$DEVICE_IP" ]; then
    echo "No speaker IP. Set DEVICE_IP or pass it as an argument." >&2
    exit 2
fi

SSH_OPTS=(-o HostKeyAlgorithms=+ssh-rsa -o PubkeyAcceptedAlgorithms=+ssh-rsa
    -o StrictHostKeyChecking=accept-new -o ConnectTimeout=10)

if [ -n "${BRIDGE_SSH_PASSWORD:-}" ]; then
    PASS=$BRIDGE_SSH_PASSWORD
else
    read -rs -p "New root password for $DEVICE_IP: " PASS; echo
    read -rs -p "Confirm: " PASS2; echo
    [ "$PASS" = "$PASS2" ] || { echo "passwords do not match" >&2; exit 1; }
fi
[ -n "$PASS" ] || { echo "empty password refused" >&2; exit 1; }

# Remote: make / writable only if needed, set the password from stdin (chpasswd),
# restore, and verify root's password field is now non-empty. One line, no
# double quotes, so it survives both shells' quoting.
REMOTE='set -e; if touch /etc/.bridge-w 2>/dev/null; then rm -f /etc/.bridge-w; RW=0; else echo remounting rootfs read-write; mount -o remount,rw /; RW=1; fi; chpasswd; sync; [ $RW = 1 ] && mount -o remount,ro /; grep -q '\''^root:[^:]'\'' /etc/shadow && echo OK:-root-password-is-set || { echo ERROR:-still-empty; exit 1; }'

printf 'root:%s\n' "$PASS" | ssh "${SSH_OPTS[@]}" "root@$DEVICE_IP" "$REMOTE"

cat <<EOF

Done. Root SSH now requires the password:
    ssh -o HostKeyAlgorithms=+ssh-rsa root@$DEVICE_IP
Keep it somewhere safe - there is no password recovery on the speaker other than
re-running enable-ssh (which does not reset the password) or a factory reset.
EOF
