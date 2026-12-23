#!/usr/bin/env bash
# Phase 3 acceptance (docs/PHASE3.md). Each section maps to a milestone.
# Exit 0 only if every check passes. ARVEIL_P3_KEEP=1 keeps the data dir.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/require.sh"
DATA="$(mktemp -d)"
PORT="${ARVEIL_P3_PORT:-18480}"
RELAY="$ROOT/relay/bin/arveil-relay"
CLI="$ROOT/core/target/debug/arveil"
RELAY_PID=""

step() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
fail() { echo "FAIL: $*"; exit 1; }
cleanup() {
  if [ -n "${SINK_PID:-}" ]; then kill "$SINK_PID" 2>/dev/null || true; wait "$SINK_PID" 2>/dev/null || true; fi
  if [ -n "$RELAY_PID" ]; then kill "$RELAY_PID" 2>/dev/null || true; wait "$RELAY_PID" 2>/dev/null || true; fi
  [ -n "${ARVEIL_P3_KEEP:-}" ] && echo "data kept in $DATA" || rm -rf "$DATA"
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
expect_fail() { local out="$1"; shift; if "$@" > "$out" 2>&1; then return 1; fi; return 0; }
# Wait until a file contains a pattern, or give up after ~20 seconds.
# Answer an older device's code on the administration device, which now
# signs only after the number is typed back (ADR-012 §3). $5 is what to
# type once the number shows: "same" types it back, anything else declines.
approve_code() {
  local fifo="$DATA/confirm.$$.$RANDOM"
  mkfifo "$fifo"
  "$CLI" device pair-approve --data-dir "$1" "$2" "$3" < "$fifo" > "$4" 2>&1 &
  local pid=$!
  exec 7> "$fifo"
  if ! wait_for "$4" "^confirm: "; then exec 7>&-; return 1; fi
  if [ "$5" = same ]; then sed -n 's/^verification code: //p' "$4" >&7; else echo "$5" >&7; fi
  exec 7>&-
  rm -f "$fifo"
  wait "$pid"
}
wait_for() {
  for _ in $(seq 1 200); do grep -q "$2" "$1" 2>/dev/null && return 0; sleep 0.1; done
  echo "--- $1 ---"; cat "$1" 2>/dev/null || true
  fail "timed out waiting for '$2' in $1"
}

(cd "$ROOT/relay" && go build -o bin/arveil-relay ./cmd/arveil-relay && go build -o bin/arveil-hintsink ./cmd/arveil-hintsink)
(cd "$ROOT/core" && cargo build -q -p arveil-cli)

# More rendezvous than one person opens: every pairing below comes from 127.0.0.1.
start_relay -max-pairings-per-addr 32
BOOTSTRAP="$(sed -n 's/^bootstrap: //p' "$DATA/relay.out" | head -1)"
"$CLI" enroll --data-dir "$DATA/alice" "$BOOTSTRAP" "$(invite)" > "$DATA/alice.enroll"

step "ADR-012 joining: one link carries the realm and the invitation"
"$RELAY" invite -data-dir "$DATA/relay" > "$DATA/join.invite"
grep -q '^invite: [0-9a-f]\{64\}$' "$DATA/join.invite" || fail "the invite line changed: $(cat "$DATA/join.invite")"
JOIN_LINK="$(sed -n 's/^link: //p' "$DATA/join.invite")"
case "$JOIN_LINK" in https://arveil.kaicorplabs.com/join#*) ;; *) fail "no join link: $(cat "$DATA/join.invite")" ;; esac
grep -q $'\e\[' "$DATA/join.invite" && fail "a QR code was printed into a file"
"$CLI" enroll --data-dir "$DATA/dave" "Te invito a Arveil: $JOIN_LINK" > "$DATA/dave.enroll"
grep -q '^identity: ' "$DATA/dave.enroll" || fail "the link did not enroll: $(cat "$DATA/dave.enroll")"
expect_fail "$DATA/erin.enroll" "$CLI" enroll --data-dir "$DATA/erin" "$JOIN_LINK" || fail "a used invitation link enrolled a second person"
"$RELAY" invite -data-dir "$DATA/relay" -link-base https://chat.example.org/ -url wss://chat.example.org/v1/channel > "$DATA/join.other"
grep -q '^link: https://chat.example.org/join#' "$DATA/join.other" || fail "-link-base was ignored: $(cat "$DATA/join.other")"

step "M3.1 pairing: two devices meet through the realm and show the same number"
"$CLI" device pair --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" > "$DATA/laptop.pair" 2>&1 &
PAIR_PID=$!
wait_for "$DATA/laptop.pair" "^code: "
CODE="$(sed -n 's/^code: //p' "$DATA/laptop.pair")"
approve_code "$DATA/alice" "$BOOTSTRAP" "$CODE" "$DATA/alice.approve" same || fail "the administration device did not answer: $(cat "$DATA/alice.approve")"
cat "$DATA/alice.approve"
wait "$PAIR_PID" || fail "the new device gave up during pairing"
SAS_ADMIN="$(sed -n 's/^verification code: //p' "$DATA/alice.approve")"
SAS_NEW="$(sed -n 's/^verification code: //p' "$DATA/laptop.pair")"
[ -n "$SAS_ADMIN" ] || fail "the administration device showed no number"
[ "$SAS_ADMIN" = "$SAS_NEW" ] || fail "the two devices show different numbers: $SAS_ADMIN vs $SAS_NEW"
echo "both devices show $SAS_ADMIN"

step "M3.1 nothing is applied before the user compares: a wrong number is refused"
expect_fail "$DATA/laptop.wrong" "$CLI" device pair-confirm --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" "0000-0000" || fail "a wrong number was accepted"
grep -q "not talking to each other" "$DATA/laptop.wrong" || fail "unexpected refusal: $(cat "$DATA/laptop.wrong")"
"$CLI" status --data-dir "$DATA/alice-laptop" > "$DATA/laptop.status0"
grep -q "^identity: none" "$DATA/laptop.status0" || fail "the device joined an identity before the number was confirmed"

step "M3.1 with the right number the device joins, and the realm logged the enrolment"
"$CLI" device pair-confirm --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" "$SAS_NEW" | tee "$DATA/laptop.confirm"
grep -q "^linked: device" "$DATA/laptop.confirm" || fail "the device did not link"
"$CLI" status --data-dir "$DATA/alice-laptop" > "$DATA/laptop.status"
"$CLI" status --data-dir "$DATA/alice" > "$DATA/alice.status"
[ "$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/laptop.status")" = "$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/alice.status")" ] || fail "the paired device belongs to another identity"
grep -q "linked device, no root key" "$DATA/laptop.status" || fail "the paired device should hold no root key"
grep -q "device linked: identity" "$DATA/relay.err" || fail "the realm did not log the enrolment"

step "M3.1 the paired device is a full member: it talks in a group with a third party"
"$CLI" enroll --data-dir "$DATA/bob" "$BOOTSTRAP" "$(invite)" > "$DATA/bob.enroll"
"$CLI" chat start --data-dir "$DATA/bob" "$BOOTSTRAP" "$(route_of "$DATA/alice.enroll")" "$(route_of "$DATA/laptop.confirm")" > "$DATA/bob.start"
"$CLI" chat sync --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" | tee "$DATA/laptop.sync1"
grep -q "joined conversation" "$DATA/laptop.sync1" || fail "the paired device did not join the group"
"$CLI" chat send --data-dir "$DATA/bob" "$BOOTSTRAP" "hola desde bob" > /dev/null
"$CLI" chat sync --data-dir "$DATA/alice-laptop" "$BOOTSTRAP" | tee "$DATA/laptop.sync2"
grep -q "message: hola desde bob" "$DATA/laptop.sync2" || fail "the paired device does not receive messages"

step "ADR-012 linking: the device with the root shows a link and signs only after the person confirms there"
linked_count() { grep -c "device linked: identity" "$DATA/relay.err" || true; }
offer_link() { # $1 = output file; leaves the offer waiting on fd 8
  mkfifo "$DATA/offer.in.$1"
  "$CLI" device link-offer --data-dir "$DATA/alice" < "$DATA/offer.in.$1" > "$DATA/$1" 2>&1 &
  OFFER_PID=$!
  exec 8> "$DATA/offer.in.$1"
  wait_for "$DATA/$1" "^link: "
  LINK="$(sed -n 's/^link: //p' "$DATA/$1")"
  case "$LINK" in https://arveil.kaicorplabs.com/link#*) ;; *) fail "no link offered: $(cat "$DATA/$1")" ;; esac
}
offer_link alice.offer
"$CLI" device link-join --data-dir "$DATA/alice-phone" "$LINK" --scanned > "$DATA/phone.join" 2>&1 &
JOIN_PID=$!
wait_for "$DATA/alice.offer" "^confirm: "
wait_for "$DATA/phone.join" "^verification code: "
SAS_OFFER="$(sed -n 's/^verification code: //p' "$DATA/alice.offer")"
[ "$SAS_OFFER" = "$(sed -n 's/^verification code: //p' "$DATA/phone.join")" ] || fail "the two screens show different numbers"
BEFORE="$(linked_count)"
sleep 1
[ "$(linked_count)" = "$BEFORE" ] || fail "a credential was published before the person confirmed"
grep -q "^linked" "$DATA/phone.join" && fail "the new device linked before the person confirmed"
echo "$SAS_OFFER" >&8; exec 8>&-
wait "$OFFER_PID" || fail "the offer failed: $(cat "$DATA/alice.offer")"
wait "$JOIN_PID" || fail "the scanned link did not finish: $(cat "$DATA/phone.join")"
grep -q "^linked: device" "$DATA/phone.join" || fail "the scanned link did not link without asking again: $(cat "$DATA/phone.join")"
[ "$(linked_count)" -gt "$BEFORE" ] || fail "the realm did not log the enrolment"
"$CLI" status --data-dir "$DATA/alice-phone" > "$DATA/phone.status"
[ "$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/phone.status")" = "$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/alice.status")" ] || fail "the linked phone belongs to another identity"
echo "linked by link after confirming $SAS_OFFER"

step "ADR-012 a photographed link answered first is visible and declined: nothing is signed"
offer_link alice.offer2
"$CLI" device link-join --data-dir "$DATA/intruder" "$LINK" --scanned > "$DATA/intruder.join" 2>&1 &
INTRUDER_PID=$!
wait_for "$DATA/alice.offer2" "^confirm: "
expect_fail "$DATA/late.join" "$CLI" device link-join --data-dir "$DATA/late-phone" "$LINK" --scanned || fail "a second device answered a link already answered"
grep -q "another device already answered this code" "$DATA/late.join" || fail "unexpected refusal: $(cat "$DATA/late.join")"
BEFORE="$(linked_count)"
echo no >&8; exec 8>&-
wait "$OFFER_PID" || fail "declining failed: $(cat "$DATA/alice.offer2")"
grep -q "^declined: nothing was signed" "$DATA/alice.offer2" || fail "the refusal was not reported: $(cat "$DATA/alice.offer2")"
if wait "$INTRUDER_PID"; then fail "a declined device linked"; fi
grep -q "declined this link" "$DATA/intruder.join" || fail "the declined device kept waiting: $(cat "$DATA/intruder.join")"
[ "$(linked_count)" = "$BEFORE" ] || fail "a declined device got a credential"

step "ADR-012 a link that crossed another app is also confirmed on the new device"
offer_link alice.offer3
"$CLI" device link-join --data-dir "$DATA/alice-tablet" "Mi enlace: $LINK" > "$DATA/tablet.join" 2>&1 &
JOIN3_PID=$!
wait_for "$DATA/alice.offer3" "^confirm: "
sed -n 's/^verification code: //p' "$DATA/alice.offer3" >&8; exec 8>&-
wait "$OFFER_PID" || fail "the offer failed: $(cat "$DATA/alice.offer3")"
wait "$JOIN3_PID" || fail "the pasted link did not finish: $(cat "$DATA/tablet.join")"
grep -q "^linked: device" "$DATA/tablet.join" && fail "a pasted link applied the grant without asking"
SAS_TABLET="$(sed -n 's/^verification code: //p' "$DATA/tablet.join")"
"$CLI" device pair-confirm --data-dir "$DATA/alice-tablet" "$BOOTSTRAP" "$SAS_TABLET" > "$DATA/tablet.confirm"
grep -q "^linked: device" "$DATA/tablet.confirm" || fail "the tablet did not link after confirming: $(cat "$DATA/tablet.confirm")"

step "M3.1 a second device answering the same code is refused, and the rendezvous is opaque and expires"
"$CLI" device pair --data-dir "$DATA/eve-target" "$BOOTSTRAP" > "$DATA/eve.pair" 2>&1 &
PAIR2_PID=$!
wait_for "$DATA/eve.pair" "^code: "
CODE2="$(sed -n 's/^code: //p' "$DATA/eve.pair")"
approve_code "$DATA/alice" "$BOOTSTRAP" "$CODE2" "$DATA/alice.approve2" same || fail "the administration device did not answer: $(cat "$DATA/alice.approve2")"
expect_fail "$DATA/bob.approve2" "$CLI" device pair-approve --data-dir "$DATA/bob" "$BOOTSTRAP" "$CODE2" < /dev/null || fail "a second device took over a pairing already answered"
grep -q "Someone else already answered this code" "$DATA/bob.approve2" || fail "unexpected refusal: $(cat "$DATA/bob.approve2")"
wait "$PAIR2_PID" || fail "the second pairing did not finish"
if need sqlite3 "rendezvous inventory"; then
  sqlite3 "$DATA/relay/realm.db" 'SELECT slot, hex(data) FROM rendezvous_slots' > "$DATA/slots"
  [ -s "$DATA/slots" ] || fail "no rendezvous rows to inspect"
  for word in "arveil" "$SAS_NEW"; do
    grep -qa "$word" "$DATA/slots" && fail "'$word' is readable in a rendezvous slot"
  done
  echo "rendezvous slots hold ciphertext only"
fi
stop_relay
start_relay -pair-ttl 2s
BOOTSTRAP2="$(sed -n 's/^bootstrap: //p' "$DATA/relay.out" | head -1)"
ARVEIL_PAIR_TIMEOUT_SECS=3 "$CLI" device pair --data-dir "$DATA/expired" "$BOOTSTRAP2" > "$DATA/expired.pair" 2>&1 &
EXP_PID=$!
wait_for "$DATA/expired.pair" "^code: "
EXPIRED_CODE="$(sed -n 's/^code: //p' "$DATA/expired.pair")"
# Nobody will answer this one; stop waiting for it.
kill "$EXP_PID" 2>/dev/null || true
wait "$EXP_PID" 2>/dev/null || true
sleep 4
expect_fail "$DATA/alice.expired" "$CLI" device pair-approve --data-dir "$DATA/alice" "$BOOTSTRAP2" "$EXPIRED_CODE" < /dev/null || fail "an expired rendezvous still worked"
grep -q "expired" "$DATA/alice.expired" || fail "unexpected error for an expired rendezvous: $(cat "$DATA/alice.expired")"
grep -q "pairing(s) removed" "$DATA/relay.err" || fail "the relay did not sweep the expired rendezvous"

step "M3.2 contact verification: both sides read the same number and pin each other"
"$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" > "$DATA/alice.sync1" 2>&1 || true
"$CLI" contact list --data-dir "$DATA/alice" | tee "$DATA/alice.contacts"
"$CLI" contact list --data-dir "$DATA/bob" | tee "$DATA/bob.contacts"
ALICE_ID="$(sed -n 's/^identity: \([0-9a-f]*\).*/\1/p' "$DATA/alice.status")"
BOB_ID="$(sed -n 's/^identity: //p' "$DATA/bob.enroll" | sed 's/ .*//' | head -1)"
[ -n "$BOB_ID" ] || fail "could not read bob's identity"
NUM_A="$(grep -A1 "^contact $BOB_ID" "$DATA/alice.contacts" | sed -n 's/^  safety number: //p')"
NUM_B="$(grep -A1 "^contact $ALICE_ID" "$DATA/bob.contacts" | sed -n 's/^  safety number: //p')"
[ -n "$NUM_A" ] || fail "alice has no safety number for bob"
[ "$NUM_A" = "$NUM_B" ] || fail "the two sides show different numbers: '$NUM_A' vs '$NUM_B'"
echo "both sides read $NUM_A"
expect_fail "$DATA/alice.badverify" "$CLI" contact verify --data-dir "$DATA/alice" "$BOB_ID" "00000 00000 00000 00000 00000 00000 00000 00000" || fail "a wrong number verified a contact"
grep -q "does not match" "$DATA/alice.badverify" || fail "unexpected refusal: $(cat "$DATA/alice.badverify")"
"$CLI" contact verify --data-dir "$DATA/alice" "$BOB_ID" "$NUM_A" | tee "$DATA/alice.verify"
grep -q "^verified: $BOB_ID" "$DATA/alice.verify" || fail "verification did not take"
"$CLI" contact verify --data-dir "$DATA/bob" "$ALICE_ID" "$NUM_B" > "$DATA/bob.verify"
"$CLI" contact list --data-dir "$DATA/alice" > "$DATA/alice.contacts2"
grep -q "^contact $BOB_ID \[verified\]" "$DATA/alice.contacts2" || fail "the contact is not shown as verified"
[ "$(grep -c '^contact ' "$DATA/alice.contacts2")" = 1 ] || fail "own devices must not appear as contacts"
"$CLI" chat history --data-dir "$DATA/bob" | tee "$DATA/bob.history"
grep -q "(verified)" "$DATA/bob.history" || fail "history does not mark verified peers"

step "M3.2 the number belongs to the identities, not to the devices"
# Alice's laptop, paired in M3.1, is a second device of the same identity:
# bob reads the same number for her.
"$CLI" contact list --data-dir "$DATA/bob" > "$DATA/bob.contacts2"
[ "$(grep -c "^contact $ALICE_ID" "$DATA/bob.contacts2")" = 1 ] || fail "a second device of the same identity should not be a second contact"
NUM_B2="$(grep -A1 "^contact $ALICE_ID" "$DATA/bob.contacts2" | sed -n 's/^  safety number: //p')"
[ "$NUM_B2" = "$NUM_B" ] || fail "the number changed when a device was added"
# A different identity gives a different number.
"$CLI" enroll --data-dir "$DATA/carol" "$BOOTSTRAP2" "$(invite)" > "$DATA/carol.enroll"
# ADR-012: a route is believed only as far as its root signed it. A route
# whose envelope key or credential hash was swapped on its way is refused
# before any KeyPackage is claimed or anything is sent.
CAROL_ROUTE="$(route_of "$DATA/carol.enroll")"
OTHER_KEY="$(printf '%064d' 7)"
for forged in \
  "$(echo "$CAROL_ROUTE" | awk -F: -v k="$OTHER_KEY" 'BEGIN{OFS=":"} {$9=k; print}')" \
  "$(echo "$CAROL_ROUTE" | awk -F: -v k="$OTHER_KEY" 'BEGIN{OFS=":"} {$5=k; print}')"; do
  expect_fail "$DATA/bob.forged" "$CLI" chat add --data-dir "$DATA/bob" "$BOOTSTRAP2" "$forged" || fail "a forged route was accepted"
  grep -q "route: " "$DATA/bob.forged" || fail "unexpected refusal: $(cat "$DATA/bob.forged")"
done
"$CLI" chat add --data-dir "$DATA/bob" "$BOOTSTRAP2" "$CAROL_ROUTE" > "$DATA/bob.addcarol"
CAROL_ID="$(sed -n 's/^identity: //p' "$DATA/carol.enroll" | sed 's/ .*//' | head -1)"
"$CLI" contact list --data-dir "$DATA/bob" > "$DATA/bob.contacts3"
NUM_C="$(grep -A1 "^contact $CAROL_ID" "$DATA/bob.contacts3" | sed -n 's/^  safety number: //p')"
[ -n "$NUM_C" ] || fail "carol is not a contact of bob"
[ "$NUM_C" != "$NUM_B" ] || fail "two identities produced the same number"

step "M3.3 resumable transfers: an interrupted upload continues where it stopped"
head -c 400000 /dev/urandom > "$DATA/foto.bin"
set +e
ARVEIL_CRASH_AFTER_CHUNKS=2 "$CLI" chat send-file --data-dir "$DATA/bob" "$BOOTSTRAP2" "$DATA/foto.bin" > "$DATA/bob.upload1" 2>&1
rc=$?
set -e
[ "$rc" = 4 ] || { cat "$DATA/bob.upload1"; fail "expected the simulated interruption to exit 4, got $rc"; }
grep -q "simulated interruption after 2 chunk" "$DATA/bob.upload1" || fail "the upload was not interrupted where expected"
"$CLI" chat send-file --data-dir "$DATA/bob" "$BOOTSTRAP2" "$DATA/foto.bin" | tee "$DATA/bob.upload2"
grep -q "upload: resuming foto.bin at 122880 of" "$DATA/bob.upload2" || fail "the upload did not resume at what the realm already held"
grep -q "^blob: .* uploaded" "$DATA/bob.upload2" || fail "the resumed upload did not finish"

step "M3.3 an interrupted download continues, and the file matches"
set +e
ARVEIL_CRASH_AFTER_DOWNLOAD_CHUNKS=2 "$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" > "$DATA/alice.dl1" 2>&1
rc=$?
set -e
[ "$rc" = 4 ] || { cat "$DATA/alice.dl1"; fail "expected the download interruption to exit 4, got $rc"; }
[ -f "$DATA/alice/downloads/foto.bin.part" ] || fail "no partial file was kept"
[ ! -f "$DATA/alice/downloads/foto.bin" ] || fail "an unverified file was written"
"$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" | tee "$DATA/alice.dl2"
grep -q "file: resuming foto.bin at 122880 bytes" "$DATA/alice.dl2" || fail "the download did not resume"
grep -q "file: foto.bin saved to" "$DATA/alice.dl2" || fail "the resumed download did not finish"
cmp "$DATA/foto.bin" "$DATA/alice/downloads/foto.bin" || fail "the resumed file does not match the original"
[ ! -f "$DATA/alice/downloads/foto.bin.part" ] || fail "the partial file was left behind"

step "M3.3 a changed file starts a new upload instead of mixing bytes"
ARVEIL_CRASH_AFTER_CHUNKS=1 "$CLI" chat send-file --data-dir "$DATA/bob" "$BOOTSTRAP2" "$DATA/foto.bin" > "$DATA/bob.upload3" 2>&1 || true
head -c 400000 /dev/urandom > "$DATA/foto.bin"
"$CLI" chat send-file --data-dir "$DATA/bob" "$BOOTSTRAP2" "$DATA/foto.bin" | tee "$DATA/bob.upload4"
grep -q "changed since the interrupted attempt; starting again" "$DATA/bob.upload4" || fail "a changed file was resumed as if it were the same"
"$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" > "$DATA/alice.dl3"
cmp "$DATA/foto.bin" "$DATA/alice/downloads/foto.bin" || fail "the second file does not match"

step "M3.4 push hint: the realm pokes an endpoint that learns only that mail exists"
SINK_PORT=$((PORT + 10))
"$ROOT/relay/bin/arveil-hintsink" -listen "127.0.0.1:$SINK_PORT" -out "$DATA/hints.log" > "$DATA/sink.out" 2>&1 &
SINK_PID=$!
for _ in $(seq 1 50); do grep -q "listening" "$DATA/sink.out" && break; sleep 0.1; done
grep -q "listening" "$DATA/sink.out" || fail "the hint sink did not start"
"$CLI" notify set --data-dir "$DATA/alice" "$BOOTSTRAP2" "http://127.0.0.1:$SINK_PORT/alice-token" | tee "$DATA/alice.notify"
grep -q "^notify: the realm will poke" "$DATA/alice.notify" || fail "the hint was not accepted"
expect_fail "$DATA/alice.badnotify" "$CLI" notify set --data-dir "$DATA/alice" "$BOOTSTRAP2" "ftp://nope/x" || fail "a non-http endpoint was accepted"

# Alice's mailbox is empty right now: the first envelope fires one hint.
"$CLI" chat send --data-dir "$DATA/bob" "$BOOTSTRAP2" "primero" > /dev/null
sleep 1
[ "$(wc -l < "$DATA/hints.log")" -ge 1 ] || fail "no hint was sent for the first envelope"
FIRST="$(wc -l < "$DATA/hints.log")"
# A second envelope into a mailbox that is no longer empty fires nothing.
"$CLI" chat send --data-dir "$DATA/bob" "$BOOTSTRAP2" "segundo" > /dev/null
sleep 1
[ "$(wc -l < "$DATA/hints.log")" = "$FIRST" ] || fail "a hint was sent for a mailbox that was already holding mail"
# After alice reads and acknowledges, the next envelope fires again.
"$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" > "$DATA/alice.sync3"
"$CLI" chat send --data-dir "$DATA/bob" "$BOOTSTRAP2" "tercero" > /dev/null
sleep 1
[ "$(wc -l < "$DATA/hints.log")" -gt "$FIRST" ] || fail "no hint after the mailbox was emptied"
cat "$DATA/hints.log"
grep -q 'body="arveil-hint/v1"' "$DATA/hints.log" || fail "the hint body is not the fixed marker"
grep -q 'query=""' "$DATA/hints.log" || fail "the realm added something to the URL"
for word in "primero" "segundo" "tercero" "$BOB_ID" "$ALICE_ID"; do
  grep -qa "$word" "$DATA/hints.log" && fail "'$word' reached the notification endpoint"
done
echo "the endpoint learned only that mail exists"

step "M3.4 with no endpoint configured nothing is sent and nothing is stored"
LINES="$(wc -l < "$DATA/hints.log")"
"$CLI" notify clear --data-dir "$DATA/alice" "$BOOTSTRAP2" | tee "$DATA/alice.notifyclear"
grep -q "hint removed" "$DATA/alice.notifyclear" || fail "the hint was not removed"
"$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" > /dev/null
"$CLI" chat send --data-dir "$DATA/bob" "$BOOTSTRAP2" "cuarto" > /dev/null
sleep 1
[ "$(wc -l < "$DATA/hints.log")" = "$LINES" ] || fail "a hint was sent after the endpoint was removed"
if need sqlite3 "removed push endpoint"; then
  [ "$(sqlite3 "$DATA/relay/realm.db" 'SELECT COUNT(*) FROM notify_hints')" = 0 ] || fail "the realm still stores an endpoint"
fi

step "ADR-014 the relay announces activity over the channel to a session that can only watch"
# Alice's mailbox still holds "cuarto": subscribing is told at once.
"$CLI" watch --data-dir "$DATA/alice" "$BOOTSTRAP2" 2 > "$DATA/alice.watch" 2>&1 &
WATCH_PID=$!
wait_for "$DATA/alice.watch" "^watch: activity 1$"
# Reading empties the mailbox while the watch session stays open; the next
# envelope is announced on it.
"$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" > /dev/null
grep -q "^watch: activity 2$" "$DATA/alice.watch" && fail "a notice arrived with nothing new"
"$CLI" chat send --data-dir "$DATA/bob" "$BOOTSTRAP2" "quinto" > /dev/null
wait_for "$DATA/alice.watch" "^watch: activity 2$"
wait "$WATCH_PID" || fail "the watch session failed: $(cat "$DATA/alice.watch")"
if need sqlite3 "stored watch key"; then
  [ "$(sqlite3 "$DATA/relay/realm.db" 'SELECT COUNT(*) FROM watch_keys')" = 1 ] || fail "the watch key was not stored"
fi
"$CLI" watch clear --data-dir "$DATA/alice" "$BOOTSTRAP2" | tee "$DATA/alice.watchclear"
grep -q "key removed" "$DATA/alice.watchclear" || fail "the watch key was not removed"
if need sqlite3 "removed watch key"; then
  [ "$(sqlite3 "$DATA/relay/realm.db" 'SELECT COUNT(*) FROM watch_keys')" = 0 ] || fail "the realm still stores a watch key"
fi
"$CLI" chat sync --data-dir "$DATA/alice" "$BOOTSTRAP2" > /dev/null

step "M3.5 a build says where it came from"
REV="0123456789abcdef0123456789abcdef01234567"
(cd "$ROOT/relay" && go build -trimpath \
  -ldflags "-X github.com/Ulzuhan/arveil/relay/internal/version.Revision=$REV" \
  -o "$DATA/arveil-relay-rev" ./cmd/arveil-relay)
"$DATA/arveil-relay-rev" -version | tee "$DATA/relay.version"
grep -q "+$REV" "$DATA/relay.version" || fail "the relay does not report the revision it was built from"
"$RELAY" -version | tee "$DATA/relay.version2"
grep -q "+" "$DATA/relay.version2" && fail "a local build must not claim a revision"
# The release workflow injects the same revision into the client and fails
# if either binary does not report it; here we check the workflow says so.
grep -q "ARVEIL_REVISION" "$ROOT/.github/workflows/release.yml" || fail "the release workflow does not inject the client revision"
grep -q "attest-build-provenance" "$ROOT/.github/workflows/release.yml" || fail "the release workflow produces no provenance"
grep -q "SHA256SUMS" "$ROOT/.github/workflows/release.yml" || fail "the release workflow publishes no checksums"

step "ADR-012 contacts: a shared link starts a request that names the link"
for who in frank gina hana ivan; do
  "$CLI" enroll --data-dir "$DATA/$who" "$BOOTSTRAP2" "$(invite)" > "$DATA/$who.enroll"
done
id_of() { sed -n 's/^identity: //p' "$DATA/$1.enroll" | sed 's/ .*//' | head -1; }
FRANK_ID="$(id_of frank)"; GINA_ID="$(id_of gina)"; HANA_ID="$(id_of hana)"
"$CLI" contact card-name --data-dir "$DATA/frank" "Frank" > /dev/null
"$CLI" contact card --data-dir "$DATA/gina" > "$DATA/gina.card"
GINA_CARD="$(sed -n 's/^card: //p' "$DATA/gina.card")"
case "$GINA_CARD" in https://arveil.kaicorplabs.com/contact#*) ;; *) fail "no contact card: $(cat "$DATA/gina.card")" ;; esac
"$CLI" contact open --data-dir "$DATA/frank" "$BOOTSTRAP2" "Escríbeme: $GINA_CARD" > "$DATA/frank.open"
grep -q "^card: identity $GINA_ID" "$DATA/frank.open" || fail "the card did not name gina: $(cat "$DATA/frank.open")"
"$CLI" chat sync --data-dir "$DATA/gina" "$BOOTSTRAP2" > "$DATA/gina.sync1"
"$CLI" chat requests --data-dir "$DATA/gina" | tee "$DATA/gina.requests"
grep -q "^request [0-9a-f]* from $FRANK_ID (used your link from [0-9]*), says it is Frank" "$DATA/gina.requests" || fail "the request does not say who and which link"
"$CLI" chat list --data-dir "$DATA/gina" > "$DATA/gina.list"
grep -q "(request: see" "$DATA/gina.list" || fail "a request was listed as a conversation"
REQUEST="$(sed -n 's/^request \([0-9a-f]*\) .*/\1/p' "$DATA/gina.requests" | head -1)"
"$CLI" chat accept --data-dir "$DATA/gina" "${REQUEST:0:12}" | tee "$DATA/gina.accept"
grep -q "accepted" "$DATA/gina.accept" || fail "accepting did not take"
"$CLI" chat requests --data-dir "$DATA/gina" > "$DATA/gina.requests2"
grep -q "^requests: none" "$DATA/gina.requests2" || fail "the accepted request is still waiting"
"$CLI" contact list --data-dir "$DATA/gina" > "$DATA/gina.contacts"
grep -q "^contact $FRANK_ID \[not verified\] Frank" "$DATA/gina.contacts" || fail "accepting did not save frank as a contact under his name"
"$CLI" chat send --data-dir "$DATA/gina" "$BOOTSTRAP2" "hola Frank" > /dev/null
"$CLI" chat sync --data-dir "$DATA/frank" "$BOOTSTRAP2" > "$DATA/frank.sync"
grep -q "message: hola Frank" "$DATA/frank.sync" || fail "frank does not hear back"

step "ADR-012 contacts: one in-person scan verifies both sides and needs no answer"
"$CLI" contact card --data-dir "$DATA/hana" --in-person > "$DATA/hana.code"
HANA_CODE="$(sed -n 's/^card: //p' "$DATA/hana.code")"
"$CLI" contact open --data-dir "$DATA/frank" "$BOOTSTRAP2" "$HANA_CODE" --scanned > "$DATA/frank.scan"
"$CLI" contact list --data-dir "$DATA/frank" > "$DATA/frank.contacts"
grep -A2 "^contact $HANA_ID \[verified\]" "$DATA/frank.contacts" | grep -q "verified: in person" || fail "the scanning side did not verify in person: $(cat "$DATA/frank.contacts")"
"$CLI" chat sync --data-dir "$DATA/hana" "$BOOTSTRAP2" > "$DATA/hana.sync"
grep -q "verified in person: $FRANK_ID" "$DATA/hana.sync" || fail "the side that showed the code did not verify the scanner: $(cat "$DATA/hana.sync")"
"$CLI" chat requests --data-dir "$DATA/hana" > "$DATA/hana.requests"
grep -q "^requests: none" "$DATA/hana.requests" || fail "an in-person scan still asked for an answer"
"$CLI" contact list --data-dir "$DATA/hana" > "$DATA/hana.contacts"
grep -A2 "^contact $FRANK_ID \[verified\]" "$DATA/hana.contacts" | grep -q "verified: in person" || fail "hana does not list frank as verified in person"
# The code works once: someone else opening it later is an ordinary request.
"$CLI" contact open --data-dir "$DATA/gina" "$BOOTSTRAP2" "$HANA_CODE" > /dev/null
"$CLI" chat sync --data-dir "$DATA/hana" "$BOOTSTRAP2" > /dev/null
"$CLI" chat requests --data-dir "$DATA/hana" > "$DATA/hana.requests2"
grep -q "from $GINA_ID (did not use any of your links)" "$DATA/hana.requests2" || fail "a spent in-person code was honoured again"

step "ADR-012 contacts: a stranger without a card is a request, and a declined one is dropped"
"$CLI" chat start --data-dir "$DATA/ivan" "$BOOTSTRAP2" "$(route_of "$DATA/gina.enroll")" > /dev/null
"$CLI" chat sync --data-dir "$DATA/gina" "$BOOTSTRAP2" > /dev/null
IVAN_REQ="$(sed -n "s/^request \([0-9a-f]*\) from $(id_of ivan) (did not use any of your links).*/\1/p" <("$CLI" chat requests --data-dir "$DATA/gina"))"
[ -n "$IVAN_REQ" ] || fail "a conversation from a stranger was joined without asking"
"$CLI" chat decline --data-dir "$DATA/gina" "${IVAN_REQ:0:12}" > "$DATA/gina.decline"
grep -q "declined" "$DATA/gina.decline" || fail "declining did not take"
"$CLI" chat send --data-dir "$DATA/ivan" "$BOOTSTRAP2" "¿hola?" > /dev/null
"$CLI" chat sync --data-dir "$DATA/gina" "$BOOTSTRAP2" > "$DATA/gina.sync3"
grep -q "message: ¿hola?" "$DATA/gina.sync3" && fail "a declined conversation still delivered a message"
"$CLI" chat list --data-dir "$DATA/gina" > "$DATA/gina.list2"
grep -q "$IVAN_REQ" "$DATA/gina.list2" && fail "a declined conversation is still listed"

step "phase 3 ok"
