#!/usr/bin/env bash
# Crash-durability test, run by `scripts/pg-test.sh crash` against its throwaway server.
# Three times: append continuously, kill -9 the whole database mid-write, restart it (PostgreSQL runs
# crash recovery), then verify: the hash chain is intact, every acknowledged command is present in full,
# nothing is half-written, and at most one command (the one in flight) is stored without being
# acknowledged. The chain continues across crashes.
#
# What this proves: committed, acknowledged events survive a database process crash, and recovery never
# leaves a torn batch. What it does not prove: loss of power or disk (fsync is on; real hardware and
# a drill on the production storage are still required, ADR eng-0018).
set -euo pipefail
cd "$(dirname "$0")/.."
: "${SOV_CRASH_BIN:?run through scripts/pg-test.sh crash}" "${SOV_CRASH_DIR:?}" "${SOV_CRASH_PORT:?}"
BIN=$SOV_CRASH_BIN DIR=$SOV_CRASH_DIR PORT=$SOV_CRASH_PORT RUNUSER=${SOV_CRASH_RUN_USER:-}
CONN="host=127.0.0.1 port=$PORT user=postgres"
ACK="$DIR/acknowledged.txt"
: > "$ACK"

run() { if [ -n "$RUNUSER" ]; then su "$RUNUSER" -c "$*"; else bash -c "$*"; fi; }
start_db() {
  if ! run "'$BIN/pg_ctl' -D '$DIR/data' -o '-p $PORT -k $DIR -c listen_addresses=127.0.0.1 -c fsync=on' -l '$DIR/log' -w start >/dev/null"; then
    echo "--- server log:" >&2; tail -20 "$DIR/log" >&2; return 1
  fi
}
crash_db() {
  local pm; pm=$(head -1 "$DIR/data/postmaster.pid")
  # SIGKILL the postmaster and every backend: no clean shutdown, no checkpoint.
  for child in $(pgrep -P "$pm" || true); do kill -9 "$child" 2>/dev/null || true; done
  kill -9 "$pm" 2>/dev/null || true
  sleep 1
  # A supervisor would reap the dead postmaster and clear its leftovers; do the same, so the restart
  # exercises PostgreSQL's crash recovery of the data directory (the point of the test).
  rm -f "$DIR/data/postmaster.pid" "$DIR/.s.PGSQL.$PORT" "$DIR/.s.PGSQL.$PORT.lock"
}

cargo build -q --release -p sov-eventstore-pg --example crash_workload --locked
WL="${CARGO_TARGET_DIR:-target}/release/examples/crash_workload"
"$WL" setup "$CONN"

next=0
for round in 1 2 3; do
  "$WL" append "$CONN" "$ACK" "$next" 2>/dev/null &
  writer=$!
  sleep "$(awk -v r="$round" 'BEGIN{printf "%.1f", 0.8 + r * 0.4}')"
  crash_db
  wait "$writer" 2>/dev/null || true
  acked=$(wc -l < "$ACK")
  echo "round $round: database killed with $acked commands acknowledged so far; restarting"
  start_db
  "$WL" verify "$CONN" "$ACK"
  next=$acked
done
echo "crash test: passed 3 kill -9 rounds, chain intact and nothing acknowledged was lost"
