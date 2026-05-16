#!/usr/bin/env bash
# Tiny lifecycle wrapper for the VSL worker so we don't keep losing
# track of stray background processes during dev.
#
# Usage:
#   tools/dev.sh start         # build (release) + start, log to /tmp/vsl.log
#   tools/dev.sh start debug   # ditto, but RUST_LOG=debug
#   tools/dev.sh stop
#   tools/dev.sh restart
#   tools/dev.sh status
#   tools/dev.sh logs          # tail -f the log
#   tools/dev.sh logs 100      # last 100 lines, no follow

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_ENV="$ROOT/../colorwave-app/.env.local"
PID_FILE="$ROOT/.vsl.pid"
LOG_FILE="/tmp/vsl.log"
BIN="$ROOT/target/release/vsl"

is_running() {
  [[ -f "$PID_FILE" ]] && kill -0 "$(cat "$PID_FILE")" 2>/dev/null
}

case "${1:-status}" in
  start)
    if is_running; then
      echo "already running (pid $(cat "$PID_FILE")); use 'restart'"
      exit 0
    fi
    echo "building (release) …"
    (cd "$ROOT" && cargo build --release >/dev/null 2>&1)
    [[ -x "$BIN" ]] || { echo "binary missing: $BIN"; exit 1; }

    LEVEL="${2:-info}"
    case "$LEVEL" in
      info|debug|warn|trace) ;;
      *) LEVEL="info" ;;
    esac

    [[ -f "$APP_ENV" ]] || { echo "missing $APP_ENV"; exit 1; }
    set -a; source "$APP_ENV"; set +a

    : >"$LOG_FILE"
    # The worker resolves model paths relative to its cwd (REFRAME_MODELS_DIR
    # defaults to "./models"). Always start from the package root so the
    # relative paths in code resolve correctly.
    cd "$ROOT"
    RUST_LOG="vsl=$LEVEL,axum=info" "$BIN" >"$LOG_FILE" 2>&1 &
    echo $! >"$PID_FILE"
    echo "started pid $(cat "$PID_FILE"), log $LOG_FILE  (level=$LEVEL)"
    # Wait for "worker starting" so caller knows it's actually up.
    for i in {1..40}; do
      grep -q "worker starting" "$LOG_FILE" 2>/dev/null && {
        echo "worker accepted startup."; exit 0;
      }
      sleep 0.25
    done
    echo "warning: didn't see 'worker starting' in 10s; check $LOG_FILE"
    ;;

  stop)
    if is_running; then
      kill "$(cat "$PID_FILE")"
      rm -f "$PID_FILE"
      echo "stopped"
    else
      pkill -f "$BIN" 2>/dev/null && echo "killed orphan worker" || echo "not running"
      rm -f "$PID_FILE"
    fi
    ;;

  restart)
    "$0" stop || true
    sleep 1
    "$0" start "${2:-info}"
    ;;

  status)
    if is_running; then
      pid=$(cat "$PID_FILE")
      echo "running, pid $pid"
      ps -p "$pid" -o pid,pcpu,pmem,rss,etime,command | tail -1
      grep -E "pipeline ready|disabled|unavailable" "$LOG_FILE" 2>/dev/null | tail -10
    else
      echo "stopped"
    fi
    ;;

  logs)
    n="${2:-}"
    if [[ -n "$n" && "$n" =~ ^[0-9]+$ ]]; then
      tail -n "$n" "$LOG_FILE"
    else
      exec tail -f "$LOG_FILE"
    fi
    ;;

  *)
    echo "usage: $0 {start [debug]|stop|restart [debug]|status|logs [N]}" >&2
    exit 1
    ;;
esac
