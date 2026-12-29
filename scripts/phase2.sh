#!/usr/bin/env bash
# Phase 2 acceptance (docs/PHASE2.md). Each section maps to a milestone.
# Exit 0 only if every check passes. ARVEIL_P2_KEEP=1 keeps the data dir.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DATA="$(mktemp -d)"
PORT="${ARVEIL_P2_PORT:-18470}"
RELAY="$ROOT/relay/bin/arveil-relay"
CLI="$ROOT/core/target/debug/arveil"
RELAY_PID=""

step() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
fail() { echo "FAIL: $*"; exit 1; }
cleanup() {
  if [ -n "${RELAY2_PID:-}" ]; then kill "$RELAY2_PID" 2>/dev/null || true; wait "$RELAY2_PID" 2>/dev/null || true; fi
  if [ -n "$RELAY_PID" ]; then kill "$RELAY_PID" 2>/dev/null || true; wait "$RELAY_PID" 2>/dev/null || true; fi
  [ -n "${ARVEIL_P2_KEEP:-}" ] && echo "data kept in $DATA" || rm -rf "$DATA"
}
trap cleanup EXIT

start_relay() {
  "$RELAY" -data-dir "$DATA/relay" -listen "127.0.0.1:$PORT" -sweep-interval 1s "$@" > "$DATA/relay.out" 2>> "$DATA/relay.err" &
  RELAY_PID=$!
  for _ in $(seq 1 50); do grep -q '^bootstrap: ' "$DATA/relay.out" && return; sleep 0.1; done
  fail "relay did not start"
}
stop_relay() { kill "$RELAY_PID"; wait "$RELAY_PID" 2>/dev/null || true; RELAY_PID=""; }
invite() { "$RELAY" invite -data-dir "$DATA/relay" | sed -n 's/^invite: //p'; }
route_of() { sed -n 's/^route: //p' "$1"; }
# Run a command expected to fail; its output goes to $2 for inspection.
expect_fail() { local out="$1"; shift; if "$@" > "$out" 2>&1; then return 1; fi; return 0; }

(cd "$ROOT/relay" && go build -o bin/arveil-relay ./cmd/arveil-relay)
(cd "$ROOT/core" && cargo build -q -p arveil-cli)

start_relay
BOOTSTRAP="$(sed -n 's/^bootstrap: //p' "$DATA/relay.out" | head -1)"
"$CLI" enroll --data-dir "$DATA/alice-phone" "$BOOTSTRAP" "$(invite)" > "$DATA/alice-phone.enroll"
"$CLI" enroll --data-dir "$DATA/bob" "$BOOTSTRAP" "$(invite)" > "$DATA/bob.enroll"

step "M2.1 device linking: alice's laptop joins without an invite; the root never leaves the phone"
"$CLI" device request --data-dir "$DATA/alice-laptop" | tee "$DATA/laptop.request"
REQ="$(sed -n 's/^request: //p' "$DATA/laptop.request")"
[ -n "$REQ" ] || fail "no link request printed"
"$CLI" device authorize --data-dir "$DATA/alice-phone" "$BOOTSTRAP" "$REQ" | tee "$DATA/phone.authorize"
grep -q "published: manifest 2" "$DATA/phone.authorize" || fail "manifest 2 not published"
grep -q "published: credential registered" "$DATA/phone.authorize" || fail "credential not registered"
GRANT="$(sed -n 's/^grant: //p' "$DATA/phone.authorize")"
"$CLI" device link --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" "$GRANT" | tee "$DATA/laptop.link"
grep -q "^linked: device" "$DATA/laptop.link" || fail "laptop did not link"
grep -q "^route: " "$DATA/laptop.link" || fail "laptop has no route"
"$CLI" status --data-dir "$DATA/alice-laptop" | tee "$DATA/laptop.status"
grep -q "linked device, no root key" "$DATA/laptop.status" || fail "laptop should hold no root key"
"$CLI" status --data-dir "$DATA/alice-phone" | tee "$DATA/phone.status"
[ "$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/phone.status")" = "$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/laptop.status")" ] || fail "identity differs between alice's devices"
grep -q "device linked: identity" "$DATA/relay.err" || fail "relay did not log the linked device"
grep -q "manifest 2 for identity" "$DATA/relay.err" || fail "relay did not log manifest 2"

step "M2.1 negative: a grant for other keys is refused; a used grant cannot link a second device"
"$CLI" device request --data-dir "$DATA/mallory" > "$DATA/mallory.request"
expect_fail "$DATA/mallory.link" "$CLI" device link --data-dir "$DATA/mallory" "$BOOTSTRAP" "$GRANT" || fail "grant for alice's laptop keys linked mallory's device"
grep -q "does not name this device's keys" "$DATA/mallory.link" || fail "unexpected refusal reason: $(cat "$DATA/mallory.link")"
expect_fail "$DATA/laptop.relink" "$CLI" device link --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" "$GRANT" || fail "laptop linked twice"
grep -q "already linked" "$DATA/laptop.relink" || fail "unexpected relink reason: $(cat "$DATA/laptop.relink")"
"$CLI" probe --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" > "$DATA/laptop.probe"
grep -q "established as enrolled device" "$DATA/laptop.probe" || fail "laptop cannot open a member session"

step "M2.2 multi-device: alice's phone adds her laptop to the group with bob; every device reads every message"
ROUTE_B="$(route_of "$DATA/bob.enroll")"
ROUTE_LAPTOP="$(route_of "$DATA/laptop.link")"
"$CLI" chat start --data-dir "$DATA/alice-phone" "$BOOTSTRAP" "$ROUTE_B" > "$DATA/phone.start"
"$CLI" chat sync --data-dir "$DATA/bob" "$BOOTSTRAP" > "$DATA/bob.sync0"
grep -q "joined conversation" "$DATA/bob.sync0" || fail "bob did not join"
"$CLI" chat add --data-dir "$DATA/alice-phone" "$BOOTSTRAP" "$ROUTE_LAPTOP" | tee "$DATA/phone.add"
grep -q "^added: device" "$DATA/phone.add" || fail "laptop not added"
"$CLI" chat sync --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" | tee "$DATA/laptop.sync1"
grep -q "joined conversation" "$DATA/laptop.sync1" || fail "laptop did not join"
grep -q "roster: 2 peer route(s)" "$DATA/laptop.sync1" || fail "laptop did not learn the phone and bob"
"$CLI" chat sync --data-dir "$DATA/bob" "$BOOTSTRAP" | tee "$DATA/bob.sync1"
grep -q "roster: 2 peer route(s)" "$DATA/bob.sync1" || fail "bob did not learn both alice devices"
"$CLI" chat send --data-dir "$DATA/bob" "$BOOTSTRAP" "hola alice, en los dos" | tee "$DATA/bob.send1"
grep -q "2 envelope(s) queued" "$DATA/bob.send1" || fail "bob did not fan out to both alice devices"
"$CLI" chat sync --data-dir "$DATA/alice-phone" "$BOOTSTRAP" | tee "$DATA/phone.sync1"
grep -q "message: hola alice, en los dos" "$DATA/phone.sync1" || fail "phone did not receive bob's message"
"$CLI" chat sync --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" | tee "$DATA/laptop.sync2"
grep -q "message: hola alice, en los dos" "$DATA/laptop.sync2" || fail "laptop did not receive bob's message"
"$CLI" chat send --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" "desde el portátil de alice" | tee "$DATA/laptop.send1"
grep -q "2 envelope(s) queued" "$DATA/laptop.send1" || fail "laptop did not fan out to the phone and bob"
"$CLI" chat sync --data-dir "$DATA/alice-phone" "$BOOTSTRAP" | tee "$DATA/phone.sync2"
grep -q "message: desde el portátil" "$DATA/phone.sync2" || fail "phone did not receive the laptop's message"
"$CLI" chat sync --data-dir "$DATA/bob" "$BOOTSTRAP" | tee "$DATA/bob.sync2"
grep -q "message: desde el portátil" "$DATA/bob.sync2" || fail "bob did not receive the laptop's message"
"$CLI" chat history --data-dir "$DATA/alice-phone" > "$DATA/phone.hist"
"$CLI" chat history --data-dir "$DATA/alice-laptop" > "$DATA/laptop.hist"
for text in "hola alice, en los dos" "desde el portátil"; do
  grep -q "$text" "$DATA/phone.hist" || fail "phone history lacks '$text'"
  grep -q "$text" "$DATA/laptop.hist" || fail "laptop history lacks '$text'"
done
grep -q "(own)" "$DATA/phone.hist" || fail "phone history does not mark the laptop as an own device"

step "M2.3 revocation: a revoked device is refused by the realm, and members pause until its leaf is gone"
# A separate group whose committer is bob2, so the removal is not the same
# action as the revocation: alice2 revokes, bob2 enacts it.
"$CLI" enroll --data-dir "$DATA/alice2-phone" "$BOOTSTRAP" "$(invite)" > "$DATA/alice2-phone.enroll"
"$CLI" enroll --data-dir "$DATA/bob2" "$BOOTSTRAP" "$(invite)" > "$DATA/bob2.enroll"
"$CLI" device request --data-dir "$DATA/alice2-laptop" > "$DATA/l2.request"
"$CLI" device authorize --data-dir "$DATA/alice2-phone" "$BOOTSTRAP" "$(sed -n 's/^request: //p' "$DATA/l2.request")" > "$DATA/p2.authorize"
"$CLI" device link --data-dir "$DATA/alice2-laptop" "$BOOTSTRAP" "$(sed -n 's/^grant: //p' "$DATA/p2.authorize")" > "$DATA/l2.link"
LAPTOP2="$(sed -n 's/^linked: device \([0-9a-f]*\) .*/\1/p' "$DATA/l2.link")"
[ -n "$LAPTOP2" ] || fail "could not read the linked device id"
"$CLI" chat start --data-dir "$DATA/bob2" "$BOOTSTRAP" "$(route_of "$DATA/alice2-phone.enroll")" "$(route_of "$DATA/l2.link")" > "$DATA/bob2.start"
"$CLI" chat sync --data-dir "$DATA/alice2-phone" "$BOOTSTRAP" > "$DATA/p2.sync1"
"$CLI" chat sync --data-dir "$DATA/alice2-laptop" "$BOOTSTRAP" > "$DATA/l2.sync1"
grep -q "joined conversation" "$DATA/l2.sync1" || fail "alice2 laptop did not join"

"$CLI" device revoke --data-dir "$DATA/alice2-phone" "$BOOTSTRAP" "$LAPTOP2" | tee "$DATA/p2.revoke"
grep -q "^revoked: device $LAPTOP2" "$DATA/p2.revoke" || fail "revocation not signed"
grep -q "the realm refuses that device from now on" "$DATA/p2.revoke" || fail "manifest not published"
grep -q "removal left to the committer" "$DATA/p2.revoke" || fail "the non-committer should not remove the leaf"
grep -q "1 revoked" "$DATA/relay.err" || fail "relay did not record the revocation"

step "M2.3 lost publication acknowledgement: retry the exact manifest against the real relay"
# Simulate a stop after the relay committed but before the client saved the ACK.
# Only this disposable plaintext fixture is edited; keys/MLS/outbox stay intact.
python3 - "$DATA/alice2-phone/client.db" <<'PY'
import sqlite3
import sys
with sqlite3.connect(sys.argv[1]) as db:
    db.execute("CREATE TABLE acceptance_manifest_sequence AS SELECT MAX(sequence) AS sequence FROM manifest")
    db.execute("UPDATE device_revocations SET relay_published = 0")
PY
"$CLI" device revoke --data-dir "$DATA/alice2-phone" "$BOOTSTRAP" "$LAPTOP2" > "$DATA/p2.revoke-retry"
grep -q "the realm refuses that device from now on" "$DATA/p2.revoke-retry" || fail "identical manifest retry was not acknowledged"
python3 - "$DATA/alice2-phone/client.db" <<'PY'
import sqlite3
import sys
with sqlite3.connect(sys.argv[1]) as db:
    before = db.execute("SELECT sequence FROM acceptance_manifest_sequence").fetchone()[0]
    after = db.execute("SELECT MAX(sequence) FROM manifest").fetchone()[0]
    assert before == after, "retry signed a new manifest"
    assert db.execute("SELECT MIN(relay_published) FROM device_revocations").fetchone()[0] == 1
    db.execute("DROP TABLE acceptance_manifest_sequence")
PY

expect_fail "$DATA/l2.sync2" "$CLI" chat sync --data-dir "$DATA/alice2-laptop" "$BOOTSTRAP" || fail "the revoked laptop still reached the relay"
grep -q "handshake" "$DATA/l2.sync2" || fail "unexpected error for the revoked device: $(cat "$DATA/l2.sync2")"

"$CLI" chat sync --data-dir "$DATA/bob2" "$BOOTSTRAP" | tee "$DATA/bob2.sync1"
grep -q "1 revoked" "$DATA/bob2.sync1" || fail "bob2 did not learn the revocation"
expect_fail "$DATA/bob2.send1" "$CLI" chat send --data-dir "$DATA/bob2" "$BOOTSTRAP" "no debería salir" || fail "bob2 sent while a revoked device was still in the group"
grep -q "paused: 1 revoked device(s) still in the group" "$DATA/bob2.send1" || fail "unexpected pause reason: $(cat "$DATA/bob2.send1")"

"$CLI" chat remove --data-dir "$DATA/bob2" "$BOOTSTRAP" "$LAPTOP2" | tee "$DATA/bob2.remove"
grep -q "^removed: leaf" "$DATA/bob2.remove" || fail "the committer did not remove the leaf"
"$CLI" chat send --data-dir "$DATA/bob2" "$BOOTSTRAP" "ya sin el portátil" | tee "$DATA/bob2.send2"
grep -q "1 envelope(s) queued" "$DATA/bob2.send2" || fail "after the removal the message should go to one device only"
"$CLI" chat sync --data-dir "$DATA/alice2-phone" "$BOOTSTRAP" | tee "$DATA/p2.sync2"
grep -q "message: ya sin el portátil" "$DATA/p2.sync2" || fail "alice2 phone did not receive the message after the removal"
expect_fail "$DATA/l2.sync3" "$CLI" chat sync --data-dir "$DATA/alice2-laptop" "$BOOTSTRAP" || fail "the removed laptop still reached the relay"

step "M2.4 coordinator succession: the group creator is revoked and the next active leaf takes over"
# Alice's laptop holds the root; her phone is the linked device that creates
# the group, so losing the phone is losing the coordinator.
"$CLI" enroll --data-dir "$DATA/alice3-laptop" "$BOOTSTRAP" "$(invite)" > "$DATA/alice3-laptop.enroll"
"$CLI" enroll --data-dir "$DATA/bob3" "$BOOTSTRAP" "$(invite)" > "$DATA/bob3.enroll"
"$CLI" enroll --data-dir "$DATA/dave3" "$BOOTSTRAP" "$(invite)" > "$DATA/dave3.enroll"
"$CLI" device request --data-dir "$DATA/alice3-phone" > "$DATA/p3.request"
"$CLI" device authorize --data-dir "$DATA/alice3-laptop" "$BOOTSTRAP" "$(sed -n 's/^request: //p' "$DATA/p3.request")" > "$DATA/l3.authorize"
"$CLI" device link --data-dir "$DATA/alice3-phone" "$BOOTSTRAP" "$(sed -n 's/^grant: //p' "$DATA/l3.authorize")" > "$DATA/p3.link"
PHONE3="$(sed -n 's/^linked: device \([0-9a-f]*\) .*/\1/p' "$DATA/p3.link")"
"$CLI" chat start --data-dir "$DATA/alice3-phone" "$BOOTSTRAP" "$(route_of "$DATA/bob3.enroll")" "$(route_of "$DATA/alice3-laptop.enroll")" > "$DATA/p3.start"
"$CLI" chat sync --data-dir "$DATA/bob3" "$BOOTSTRAP" > "$DATA/bob3.sync1"
"$CLI" chat sync --data-dir "$DATA/alice3-laptop" "$BOOTSTRAP" > "$DATA/l3.sync1"
grep -q "joined conversation" "$DATA/l3.sync1" || fail "alice3 laptop did not join"

"$CLI" device revoke --data-dir "$DATA/alice3-laptop" "$BOOTSTRAP" "$PHONE3" | tee "$DATA/l3.revoke"
grep -q "removal left to the committer" "$DATA/l3.revoke" || fail "the laptop is not the committer and must not remove the leaf"
"$CLI" chat sync --data-dir "$DATA/bob3" "$BOOTSTRAP" | tee "$DATA/bob3.sync2"
grep -q "1 revoked" "$DATA/bob3.sync2" || fail "bob3 did not learn that the coordinator was revoked"
"$CLI" chat remove --data-dir "$DATA/bob3" "$BOOTSTRAP" "$PHONE3" | tee "$DATA/bob3.remove"
grep -q "^removed: leaf 0" "$DATA/bob3.remove" || fail "the successor did not remove the revoked coordinator"
"$CLI" chat sync --data-dir "$DATA/alice3-laptop" "$BOOTSTRAP" | tee "$DATA/l3.sync2"
grep -q "commit from leaf 1 applied" "$DATA/l3.sync2" || fail "the laptop did not accept the successor's commit"
"$CLI" chat send --data-dir "$DATA/bob3" "$BOOTSTRAP" "el grupo sigue vivo" > "$DATA/bob3.send"
"$CLI" chat sync --data-dir "$DATA/alice3-laptop" "$BOOTSTRAP" | tee "$DATA/l3.sync3"
grep -q "message: el grupo sigue vivo" "$DATA/l3.sync3" || fail "the group did not survive the loss of its creator"

step "M2.4 the next device takes a revoked one of the same person out on its own, after reading its mailbox"
"$CLI" enroll --data-dir "$DATA/alice7-laptop" "$BOOTSTRAP" "$(invite)" > "$DATA/alice7-laptop.enroll"
"$CLI" enroll --data-dir "$DATA/bob7" "$BOOTSTRAP" "$(invite)" > "$DATA/bob7.enroll"
"$CLI" device request --data-dir "$DATA/alice7-phone" > "$DATA/p7.request"
"$CLI" device authorize --data-dir "$DATA/alice7-laptop" "$BOOTSTRAP" "$(sed -n 's/^request: //p' "$DATA/p7.request")" > "$DATA/l7.authorize"
"$CLI" device link --data-dir "$DATA/alice7-phone" "$BOOTSTRAP" "$(sed -n 's/^grant: //p' "$DATA/l7.authorize")" > "$DATA/p7.link"
PHONE7="$(sed -n 's/^linked: device \([0-9a-f]*\) .*/\1/p' "$DATA/p7.link")"
"$CLI" chat start --data-dir "$DATA/alice7-phone" "$BOOTSTRAP" "$(route_of "$DATA/alice7-laptop.enroll")" "$(route_of "$DATA/bob7.enroll")" > "$DATA/p7.start"
"$CLI" chat send --data-dir "$DATA/alice7-phone" "$BOOTSTRAP" "lo último desde el móvil" > "$DATA/p7.send"
"$CLI" device revoke --data-dir "$DATA/alice7-laptop" "$BOOTSTRAP" "$PHONE7" | tee "$DATA/l7.revoke"
grep -q "removal left to this device" "$DATA/l7.revoke" || fail "the laptop comes next and did not say so"
grep -q "message: lo último desde el móvil" "$DATA/l7.revoke" || fail "the laptop did not read its mailbox before the removal"
grep -q "^removed: leaf 0" "$DATA/l7.revoke" || fail "the laptop did not take the revoked phone out"
"$CLI" chat send --data-dir "$DATA/alice7-laptop" "$BOOTSTRAP" "ya sin el móvil" > "$DATA/l7.send"
"$CLI" chat sync --data-dir "$DATA/bob7" "$BOOTSTRAP" | tee "$DATA/bob7.sync"
grep -q "commit from leaf 1 applied" "$DATA/bob7.sync" || fail "bob7 did not accept the removal"
grep -q "message: ya sin el móvil" "$DATA/bob7.sync" || fail "bob7 did not receive the message after the removal"

step "M2.4 negative: a leaf that is not the lowest active one still cannot commit"
expect_fail "$DATA/l3.add" "$CLI" chat add --data-dir "$DATA/alice3-laptop" "$BOOTSTRAP" "$(route_of "$DATA/dave3.enroll")" || fail "leaf 2 committed while leaf 1 was active"
grep -q "only the lowest active leaf may commit" "$DATA/l3.add" || fail "unexpected refusal: $(cat "$DATA/l3.add")"
"$CLI" chat add --data-dir "$DATA/bob3" "$BOOTSTRAP" "$(route_of "$DATA/dave3.enroll")" | tee "$DATA/bob3.add"
grep -q "^added: device" "$DATA/bob3.add" || fail "the successor cannot add members"

step "M2.5 total loss: the identity comes back from its kit, the history from its archive"
"$CLI" enroll --data-dir "$DATA/alice4" "$BOOTSTRAP" "$(invite)" > "$DATA/alice4.enroll"
"$CLI" enroll --data-dir "$DATA/bob4" "$BOOTSTRAP" "$(invite)" > "$DATA/bob4.enroll"
"$CLI" status --data-dir "$DATA/alice4" > "$DATA/alice4.status"
ALICE4_OLD_DEV="$(sed -n 's/^device: *\([0-9a-f]*\) .*/\1/p' "$DATA/alice4.status")"
"$CLI" chat start --data-dir "$DATA/bob4" "$BOOTSTRAP" "$(route_of "$DATA/alice4.enroll")" > "$DATA/bob4.start"
"$CLI" chat sync --data-dir "$DATA/alice4" "$BOOTSTRAP" > "$DATA/alice4.sync1"
"$CLI" chat send --data-dir "$DATA/bob4" "$BOOTSTRAP" "mensaje de antes del desastre" > /dev/null
"$CLI" chat sync --data-dir "$DATA/alice4" "$BOOTSTRAP" | tee "$DATA/alice4.sync2"
grep -q "message: mensaje de antes del desastre" "$DATA/alice4.sync2" || fail "alice4 did not receive the first message"

"$CLI" kit export --data-dir "$DATA/alice4" "$DATA/alice4.kit" | tee "$DATA/alice4.kitout"
KIT4="$(sed -n 's/^secret: //p' "$DATA/alice4.kitout")"
"$CLI" archive export --data-dir "$DATA/alice4" "$DATA/alice4.archive" | tee "$DATA/alice4.arcout"
ARC4="$(sed -n 's/^secret: //p' "$DATA/alice4.arcout")"
head -c 21 "$DATA/alice4.kit" | grep -q "age-encryption.org/v1" || fail "the kit is not an age file"
for word in "mensaje de antes" "$ALICE4_OLD_DEV"; do
  grep -qa "$word" "$DATA/alice4.kit" && fail "'$word' found in plaintext in the kit"
  grep -qa "$word" "$DATA/alice4.archive" && fail "'$word' found in plaintext in the archive"
done
echo "kit and archive hold no plaintext"

# Everything alice4 had is gone: device keys, MLS state, history.
rm -rf "$DATA/alice4"
"$CLI" kit restore --data-dir "$DATA/alice4-new" "$BOOTSTRAP" "$DATA/alice4.kit" "$KIT4" | tee "$DATA/alice4.restore"
grep -q "^restored: identity" "$DATA/alice4.restore" || fail "the identity did not come back"
grep -q "recovered: the realm accepted the new device" "$DATA/alice4.restore" || fail "the realm refused the recovered device"
grep -q "warning: the realm held manifest" "$DATA/alice4.restore" && fail "no rollback should be reported against a healthy realm"
ROUTE4="$(route_of "$DATA/alice4.restore")"
[ -n "$ROUTE4" ] || fail "the recovered device has no route"

step "M2.5 the group notices: the lost device is revoked, removed, and the recovered one is added anew"
"$CLI" chat sync --data-dir "$DATA/bob4" "$BOOTSTRAP" | tee "$DATA/bob4.sync1"
grep -q "revoked" "$DATA/bob4.sync1" || fail "bob4 did not learn that alice4's device was lost"
expect_fail "$DATA/bob4.send1" "$CLI" chat send --data-dir "$DATA/bob4" "$BOOTSTRAP" "nada" || fail "bob4 sent to a revoked device"
grep -q "paused: 1 revoked device(s)" "$DATA/bob4.send1" || fail "unexpected pause: $(cat "$DATA/bob4.send1")"
"$CLI" chat remove --data-dir "$DATA/bob4" "$BOOTSTRAP" "$ALICE4_OLD_DEV" > "$DATA/bob4.remove"
"$CLI" chat add --data-dir "$DATA/bob4" "$BOOTSTRAP" "$ROUTE4" | tee "$DATA/bob4.add4"
grep -q "^added: device" "$DATA/bob4.add4" || fail "the recovered device was not added"
"$CLI" chat sync --data-dir "$DATA/alice4-new" "$BOOTSTRAP" | tee "$DATA/alice4.sync3"
grep -q "joined conversation" "$DATA/alice4.sync3" || fail "the recovered device did not join"
grep -q "mensaje de antes del desastre" "$DATA/alice4.sync3" && fail "a new device must not read messages from before its Add"
"$CLI" chat send --data-dir "$DATA/bob4" "$BOOTSTRAP" "bienvenida de vuelta" > /dev/null
"$CLI" chat sync --data-dir "$DATA/alice4-new" "$BOOTSTRAP" | tee "$DATA/alice4.sync4"
grep -q "message: bienvenida de vuelta" "$DATA/alice4.sync4" || fail "the recovered device does not receive new messages"

step "M2.5 the archive is history: imported records are never new events and are never re-sent"
"$CLI" chat history --data-dir "$DATA/alice4-new" > "$DATA/alice4.hist1"
grep -q "mensaje de antes del desastre" "$DATA/alice4.hist1" && fail "the old message should not be there before the import"
"$CLI" archive import --data-dir "$DATA/alice4-new" "$DATA/alice4.archive" "$ARC4" | tee "$DATA/alice4.import"
grep -q "^imported: 1 archived record" "$DATA/alice4.import" || fail "the archive did not import"
"$CLI" chat history --data-dir "$DATA/alice4-new" | tee "$DATA/alice4.hist2"
grep -q "\[archived received\] mensaje de antes del desastre" "$DATA/alice4.hist2" || fail "the archived record is not in the history"
"$CLI" chat sync --data-dir "$DATA/bob4" "$BOOTSTRAP" | tee "$DATA/bob4.sync2"
grep -q "synced: 0 envelope" "$DATA/bob4.sync2" || fail "importing an archive must not send anything"
"$CLI" archive import --data-dir "$DATA/alice4-new" "$DATA/alice4.archive" "$ARC4" | tee "$DATA/alice4.import2"
grep -q "1 already present" "$DATA/alice4.import2" || fail "a second import should be idempotent"

step "M2.5 a realm restored from an older snapshot is reported, never believed (I-08)"
PORT2=$((PORT + 1))
"$RELAY" -data-dir "$DATA/relay2" -listen "127.0.0.1:$PORT2" > "$DATA/relay2.out" 2>> "$DATA/relay2.err" &
RELAY2_PID=$!
for _ in $(seq 1 50); do grep -q '^bootstrap: ' "$DATA/relay2.out" && break; sleep 0.1; done
BOOT2="$(sed -n 's/^bootstrap: //p' "$DATA/relay2.out" | head -1)"
[ -n "$BOOT2" ] || fail "the second relay did not start"
INV2="$("$RELAY" invite -data-dir "$DATA/relay2" | sed -n 's/^invite: //p')"
"$CLI" enroll --data-dir "$DATA/alice5" "$BOOT2" "$INV2" > "$DATA/alice5.enroll"
cp -R "$DATA/relay2" "$DATA/relay2-snapshot"   # the realm as it was at manifest 1
"$CLI" device request --data-dir "$DATA/alice5-b" > "$DATA/a5b.request"
"$CLI" device authorize --data-dir "$DATA/alice5" "$BOOT2" "$(sed -n 's/^request: //p' "$DATA/a5b.request")" > "$DATA/a5.authorize"
"$CLI" kit export --data-dir "$DATA/alice5" "$DATA/alice5.kit" > "$DATA/alice5.kitout"
KIT5="$(sed -n 's/^secret: //p' "$DATA/alice5.kitout")"
kill "$RELAY2_PID"; wait "$RELAY2_PID" 2>/dev/null || true
rm -rf "$DATA/relay2"; mv "$DATA/relay2-snapshot" "$DATA/relay2"
"$RELAY" -data-dir "$DATA/relay2" -listen "127.0.0.1:$PORT2" > "$DATA/relay2b.out" 2>> "$DATA/relay2.err" &
RELAY2_PID=$!
for _ in $(seq 1 50); do grep -q '^bootstrap: ' "$DATA/relay2b.out" && break; sleep 0.1; done
"$CLI" kit restore --data-dir "$DATA/alice5-new" "$BOOT2" "$DATA/alice5.kit" "$KIT5" | tee "$DATA/alice5.restore"
grep -q "warning: the realm held manifest 1 while this kit knows 2" "$DATA/alice5.restore" || fail "the rollback was not reported"
grep -q "check revocations against a surviving device or a contact" "$DATA/alice5.restore" || fail "the rollback report gives no guidance"
kill "$RELAY2_PID"; wait "$RELAY2_PID" 2>/dev/null || true; RELAY2_PID=""

step "M2.6 encryption at rest: the same conversation, with the client database keyed"
KEY="$(head -c 32 /dev/urandom | xxd -p | tr -d '\n')"
export ARVEIL_DB_KEY="$KEY"
"$CLI" enroll --data-dir "$DATA/alice6" "$BOOTSTRAP" "$(invite)" > "$DATA/alice6.enroll"
"$CLI" enroll --data-dir "$DATA/bob6" "$BOOTSTRAP" "$(invite)" > "$DATA/bob6.enroll"
ROUTE6="$(route_of "$DATA/bob6.enroll")"
"$CLI" chat start --data-dir "$DATA/alice6" "$BOOTSTRAP" "$ROUTE6" > "$DATA/alice6.start"
"$CLI" chat sync --data-dir "$DATA/bob6" "$BOOTSTRAP" > "$DATA/bob6.sync1"
"$CLI" chat send --data-dir "$DATA/alice6" "$BOOTSTRAP" "esto vive cifrado en disco" > /dev/null
"$CLI" chat sync --data-dir "$DATA/bob6" "$BOOTSTRAP" | tee "$DATA/bob6.sync2"
grep -q "message: esto vive cifrado en disco" "$DATA/bob6.sync2" || fail "the conversation does not work with a key set"
"$CLI" status --data-dir "$DATA/bob6" | tee "$DATA/bob6.status"
grep -q "database: encrypted at rest with ARVEIL_DB_KEY" "$DATA/bob6.status" || fail "status does not report encryption"
ID6="$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/bob6.status")"
DEV6="$(sed -n 's/^device: *\([0-9a-f]*\) .*/\1/p' "$DATA/bob6.status")"
head -c 15 "$DATA/bob6/client.db" | grep -q "SQLite format 3" && fail "the client database still has a plaintext SQLite header"
for word in "esto vive cifrado" "$ID6" "$DEV6" "arveil-route"; do
  grep -qa "$word" "$DATA/bob6/client.db" && fail "'$word' is readable in the client database"
done
echo "client database: no header, no message, no identity, no device id, no route"

step "M2.6 negative: the wrong key, or no key, does not open it"
ARVEIL_DB_KEY="$(head -c 32 /dev/urandom | xxd -p | tr -d '\n')" expect_fail "$DATA/bob6.wrong" "$CLI" status --data-dir "$DATA/bob6" || fail "another key opened the database"
grep -q "encrypted with a different key" "$DATA/bob6.wrong" || fail "unexpected error for a wrong key: $(cat "$DATA/bob6.wrong")"
ARVEIL_DB_KEY="demasiado-corta" expect_fail "$DATA/bob6.short" "$CLI" status --data-dir "$DATA/bob6" || fail "a low-entropy key was accepted"
grep -q "must be 32 bytes as 64 hex characters" "$DATA/bob6.short" || fail "unexpected error for a bad key: $(cat "$DATA/bob6.short")"
unset ARVEIL_DB_KEY
expect_fail "$DATA/bob6.nokey" "$CLI" status --data-dir "$DATA/bob6" || fail "the database opened without its key"
"$CLI" status --data-dir "$DATA/alice2-phone" | tee "$DATA/plain.status"
grep -q "database: NOT encrypted at rest" "$DATA/plain.status" || fail "an unkeyed database must say so"

step "phase 2 ok"
