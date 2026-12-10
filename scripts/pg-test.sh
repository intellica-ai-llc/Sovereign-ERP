#!/usr/bin/env bash
# Runs the PostgreSQL event-store tests against a throwaway server that this script starts and removes.
#
#   scripts/pg-test.sh            # the integration tests
#   scripts/pg-test.sh crash      # the crash-durability test as well
#
# Needs PostgreSQL 16 or newer (initdb, pg_ctl) on PATH, or in /usr/lib/postgresql/*/bin (Debian and
# Ubuntu: `sudo apt-get install postgresql`), or point PGBIN at the directory holding them. PostgreSQL
# refuses to run as root; as root this script runs the server as the user named in PG_RUN_USER.
set -euo pipefail
cd "$(dirname "$0")/.."

find_bin() {
  if [ -n "${PGBIN:-}" ] && [ -x "$PGBIN/initdb" ]; then echo "$PGBIN"; return; fi
  if command -v initdb >/dev/null 2>&1; then dirname "$(command -v initdb)"; return; fi
  for d in /usr/lib/postgresql/*/bin /usr/local/pgsql/bin /opt/homebrew/opt/postgresql*/bin; do
    if [ -x "$d/initdb" ]; then echo "$d"; fi
  done | sort -V | tail -1
}
BIN=$(find_bin)
if [ -z "$BIN" ]; then
  echo "PostgreSQL was not found. Install it (sudo apt-get install postgresql) or set PGBIN." >&2
  exit 2
fi

DIR=$(mktemp -d)
PORT=${PG_TEST_PORT:-$((20000 + RANDOM % 20000))}
RUN=()
if [ "$(id -u)" -eq 0 ]; then
  USER_NAME=${PG_RUN_USER:-pguser}
  id "$USER_NAME" >/dev/null 2>&1 || useradd -m "$USER_NAME"
  chown "$USER_NAME" "$DIR"
  chmod -R a+rX "$(dirname "$BIN")" 2>/dev/null || true
  RUN=(su "$USER_NAME" -c)
fi
run() { if [ ${#RUN[@]} -gt 0 ]; then "${RUN[@]}" "$*"; else bash -c "$*"; fi; }

cleanup() { run "'$BIN/pg_ctl' -D '$DIR/data' -m immediate stop >/dev/null 2>&1 || true"; rm -rf "$DIR"; }
trap cleanup EXIT

run "'$BIN/initdb' -D '$DIR/data' -A trust -U postgres >/dev/null"
run "'$BIN/pg_ctl' -D '$DIR/data' -o '-p $PORT -k $DIR -c listen_addresses=127.0.0.1 -c fsync=on' -l '$DIR/log' -w start >/dev/null"
echo "PostgreSQL $("$BIN/postgres" --version | awk '{print $3}') on port $PORT"

export SOV_TEST_DATABASE_URL="host=127.0.0.1 port=$PORT user=postgres"
cargo test -p sov-eventstore -p sov-eventstore-pg --locked

if [ "${1:-}" = "crash" ]; then
  export SOV_CRASH_BIN="$BIN" SOV_CRASH_DIR="$DIR" SOV_CRASH_PORT="$PORT" SOV_CRASH_RUN_USER="${USER_NAME:-}"
  bash scripts/pg-crash-test.sh
fi
