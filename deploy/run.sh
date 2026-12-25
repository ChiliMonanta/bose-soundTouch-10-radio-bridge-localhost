#!/bin/sh
# bose-bridge supervisor (BusyBox sh compatible).
# Installed as /mnt/nv/bose-bridge/run.sh and started at boot by
# /etc/init.d/S99bose-bridge.
#
# Starts bose-bridge and restarts it when it exits, with increasing delays.
# After MAX_RESTARTS failures in a row it GIVES UP: no endless restart loop.
# The reason is then in $FAILED (persistent) and in the live log.
#
# Usage: run.sh start|stop|restart|status|log [-f|N]|reset

DIR=$(cd "$(dirname "$0")" && pwd)
SELF="$DIR/run.sh"
BIN="$DIR/bose-bridge"
CONF="$DIR/bose-bridge.yaml"
STATE=/tmp/bose-bridge           # RAM: pid files and live log
LOG="$STATE/bose-bridge.log"
FAILED="$DIR/FAILED"             # persistent; written only when giving up

# Defaults; override in $DIR/run.env (plain sh variable assignments).
MAX_RESTARTS=5                   # restarts allowed after quick failures in a row
STABLE_SECS=300                  # a run at least this long resets the counter
BACKOFF_SECS="5 10 20 40 60"     # delay before restart 1, 2, ... (last repeats)
POLL_SECS=5                      # how often the child is checked / log rotated
LOG_MAX_BYTES=262144             # rotate live log at 256 KB (one .1 copy kept)

# shellcheck disable=SC1091
[ -f "$DIR/run.env" ] && . "$DIR/run.env"

now() { date '+%Y-%m-%dT%H:%M:%S'; }
uptime_s() { cut -d. -f1 /proc/uptime; }
log() { echo "$(now) SUPERVISOR $*" >> "$LOG"; }

backoff() {
    n=$1
    d=10
    for v in $BACKOFF_SECS; do
        d=$v
        n=$((n - 1))
        [ "$n" -le 0 ] && break
    done
    echo "$d"
}

rotate() {
    [ -f "$LOG" ] || return 0
    size=$(wc -c < "$LOG")
    if [ "$size" -gt "$LOG_MAX_BYTES" ]; then
        cp "$LOG" "$LOG.1"
        : > "$LOG"      # child writes with O_APPEND, so truncating is safe
    fi
}

# Prints the pid stored in file $1 if that process is alive.
alive_pid() {
    [ -f "$1" ] || return 1
    p=$(cat "$1" 2>/dev/null)
    [ -n "$p" ] && kill -0 "$p" 2>/dev/null && echo "$p"
}

# Interruptible sleep: signals are handled immediately.
nap() {
    sleep "$1" &
    wait $!
}

stop_child() {
    p=$(alive_pid "$STATE/bose-bridge.pid") || return 0
    kill "$p" 2>/dev/null
    i=0
    while kill -0 "$p" 2>/dev/null && [ $i -lt 10 ]; do
        sleep 1
        i=$((i + 1))
    done
    kill -9 "$p" 2>/dev/null
    rm -f "$STATE/bose-bridge.pid"
}

give_up() {
    log "GIVING UP after $MAX_RESTARTS restarts (last exit code $1)." \
        "Details: $FAILED. Fix the problem, then: sh $SELF reset"
    {
        echo "bose-bridge gave up: $(now) (uptime $(uptime_s)s)"
        echo "restarts: $MAX_RESTARTS, last exit code: $1"
        echo "--- last 50 log lines ($LOG):"
        tail -n 50 "$LOG"
    } > "$FAILED"
    sync
    rm -f "$STATE/run.pid"
    exit 1
}

supervise() {
    trap '' HUP
    trap 'stop_child; rm -f "$STATE/run.pid"; log "stopped"; exit 0' TERM INT
    echo $$ > "$STATE/run.pid"
    failures=0
    while :; do
        started=$(uptime_s)
        "$BIN" -c "$CONF" >> "$LOG" 2>&1 &
        child=$!
        echo "$child" > "$STATE/bose-bridge.pid"
        log "started bose-bridge (pid $child)"

        while kill -0 "$child" 2>/dev/null; do
            nap "$POLL_SECS"
            rotate
        done
        wait "$child"
        code=$?
        rm -f "$STATE/bose-bridge.pid"

        ran=$(($(uptime_s) - started))
        [ "$ran" -ge "$STABLE_SECS" ] && failures=0
        failures=$((failures + 1))
        log "bose-bridge exited with code $code after ${ran}s"

        [ "$failures" -gt "$MAX_RESTARTS" ] && give_up "$code"
        d=$(backoff "$failures")
        log "restart $failures/$MAX_RESTARTS in ${d}s"
        nap "$d"
    done
}

start() {
    if [ ! -f "$BIN" ]; then
        echo "error: $BIN not found" >&2
        return 1
    fi
    mkdir -p "$STATE"
    if p=$(alive_pid "$STATE/run.pid"); then
        echo "already running (supervisor pid $p)"
        return 0
    fi
    if ! mkdir "$STATE/start.lock" 2>/dev/null; then
        echo "start already in progress"
        return 0
    fi
    # A failure from an earlier run/boot is kept as FAILED.prev for reference.
    [ -f "$FAILED" ] && mv -f "$FAILED" "$FAILED.prev"
    sh "$SELF" supervise < /dev/null > /dev/null 2>&1 &
    i=0
    while [ ! -f "$STATE/run.pid" ] && [ $i -lt 20 ]; do
        sleep 1
        i=$((i + 1))
    done
    rmdir "$STATE/start.lock"
    echo "started (supervisor pid $(cat "$STATE/run.pid" 2>/dev/null)), log: $LOG"
}

stop() {
    if p=$(alive_pid "$STATE/run.pid"); then
        kill "$p"
        i=0
        while kill -0 "$p" 2>/dev/null && [ $i -lt 15 ]; do
            sleep 1
            i=$((i + 1))
        done
    fi
    stop_child   # also covers a child left behind by a killed supervisor
    rm -f "$STATE/run.pid"
    echo "stopped"
}

status() {
    rc=0
    if p=$(alive_pid "$STATE/run.pid"); then
        echo "supervisor: running (pid $p)"
    else
        echo "supervisor: not running"
        rc=1
    fi
    if p=$(alive_pid "$STATE/bose-bridge.pid"); then
        echo "bose-bridge: running (pid $p)"
    else
        echo "bose-bridge: not running"
        rc=1
    fi
    if [ -f "$FAILED" ]; then
        echo
        echo "!! GAVE UP - see $FAILED (clear with: sh $SELF reset)"
        head -n 2 "$FAILED"
    fi
    [ -f "$FAILED.prev" ] && echo "(earlier failure report: $FAILED.prev)"
    if [ -f "$LOG" ]; then
        echo
        echo "--- last log lines ($LOG):"
        tail -n 8 "$LOG"
    fi
    return $rc
}

case "${1:-}" in
    start) start ;;
    stop) stop ;;
    restart) stop; start ;;
    status) status ;;
    log)
        if [ "${2:-}" = "-f" ]; then
            tail -f "$LOG"
        else
            tail -n "${2:-50}" "$LOG"
        fi
        ;;
    reset)
        stop
        rm -f "$FAILED" "$FAILED.prev"
        start
        ;;
    supervise) supervise ;;
    *)
        echo "usage: $0 start|stop|restart|status|log [-f|N]|reset" >&2
        exit 2
        ;;
esac
