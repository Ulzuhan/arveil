# Running a realm

This is the operator's page: how to install the relay, put it where your family can reach it, watch it, back it up and get it back. It assumes one machine at home. Several relays are [ADR-007](adr/ADR-007-optional-realm-redundancy.md) and out of V1.

What the realm holds and what it does not is the whole reason the rest of this is short: no plaintext, no group identifiers, no conversation table. What it does hold is worth protecting anyway, because it is enough to impersonate the realm: the signing key and the Noise key under `server-secrets/`.

## Install

**Rootless Podman staging.** For a persistent test server with systemd startup,
commit-tagged images, updates and remote CLI acceptance, follow the
[Podman staging guide](PODMAN.md).

**Container.** The image carries the binary and nothing else, not even a shell.

```
docker build -f relay/Dockerfile -t arveil-relay .
docker compose -f relay/compose.yaml up -d
```

**Versioned images.** On `v*` release tags, `.github/workflows/relay-image.yml` publishes
`ghcr.io/ulzuhan/arveil-relay:<version>` for Linux x86-64 and ARM64, also
tagged with the full commit and with signed build provenance
(`gh attestation verify oci://ghcr.io/ulzuhan/arveil-relay:<version> --owner
Ulzuhan`). Each image's binary reports that commit with `-version`. Pull
requests that touch the relay build both architectures without publishing.
On a tag, nothing is built or pushed until a maintainer approves the run in
the repository's `release` environment. For code newer than the published
release, build the selected source as above. See [beta readiness](BETA_READINESS.md)
for client/relay compatibility and upgrade order.

**Release identity and verification.** Download relay/CLI binaries and
`SHA256SUMS-cli-relay.txt` together from the selected [release](https://github.com/Ulzuhan/arveil/releases).
Verify the checksums and `gh attestation verify <binary> --repo Ulzuhan/arveil`
before installing. New release builds report their tag version and full source
commit through `arveil-relay -version` and `arveil version`; the image reports the
same identity. Local builds retain development versions. The original v0.1.0
artifacts reported a development version; use their recorded commit to identify them.

Choose a relay whose release notes explicitly cover the installed clients.
Public relay/CLI v0.2.0 supports beta 6; its package upgrade evidence closed
[#133](https://github.com/Ulzuhan/arveil/issues/133). Beta 7 activity notices
require newer compatible relay source with schema 7, as recorded in
[the beta record](BETA_READINESS.md); the v0.2.0 binaries use schema 5.
Back up first,
upgrade the relay before dependent clients, and retain the binary matching each
backup. A schema migration does not support reopening data with an older binary.

**systemd.** Copy [`relay/packaging/arveil-relay.service`](https://github.com/Ulzuhan/arveil/blob/main/relay/packaging/arveil-relay.service), which runs as its own user with a hardened service section and keeps its data in `/var/lib/arveil`.

**By hand.** `arveil-relay -data-dir ./data -listen 127.0.0.1:8447`. The first line it prints is the bootstrap string; that is what a device needs to find and authenticate the realm.

Either way, the first thing after starting is one invite per person:

```
arveil-relay invite -data-dir /var/lib/arveil
```

It prints the token (`invite:`) and a join link (`link:`) that carries the realm and the invitation together, drawn as a QR code on a terminal ([ADR-012](adr/ADR-012-qr-codes-and-links.md)). The link opens `https://arveil.kaicorplabs.com` unless `-link-base` names another page; the invitation sits in the URL fragment, which no web server receives. The relay records the endpoint it advertises first in `advertised-endpoint` inside the data directory, and `invite` names it unless `-url` says otherwise.

## How people reach it

The channel is carrier independent ([ADR-008](adr/ADR-008-carrier-independent-transport.md)): the Noise handshake authenticates the realm and encrypts everything inside, so whatever carries it cannot read it. That is why a tunnel that terminates TLS is acceptable here and would not be elsewhere.

| Path | What to run | What it costs |
|---|---|---|
| LAN | `-listen 0.0.0.0:8447 -advertise lan=ws://<host>:8447/v1/channel` | Nothing leaves the house, and nothing works away from it |
| Tailscale | The same, bound to the tailnet address, advertised as `tailnet=` | Your tailnet coordinator learns who connects to what, and when |
| Cloudflare Tunnel | `cloudflared tunnel run` pointing at a local proxy, advertised as `public=wss://realm.example.org/v1/channel`; follow [the tunnel recipe](TUNNEL.md) | Cloudflare sees connection metadata and terminates TLS; it sees opaque frames, never content |
| TLS by the relay | `-tls-cert cert.pem -tls-key key.pem`, advertised as `wss://` | You own certificate renewal, and the port is exposed directly. It speaks HTTP/1.1 only. With v0.2.0, let a proxy terminate TLS instead |

Advertise several and clients try them in order, skipping the ones that do not answer. Put `public` first when there is one:

```
arveil-relay -advertise "public=wss://realm.example.org/v1/channel,lan=ws://192.0.2.10:8447/v1/channel"
```

The first one is the only address written into invitations, contact cards and pairing codes, so with `lan` first they work only inside the house. The price is that devices at home try the public route first too.

Behind a proxy every connection appears to come from the proxy, so the per-address limits stop separating people. Turn on `-trust-forwarded-for` **only** if every connection reaches the relay through a proxy you trust. The relay then reads the last `X-Forwarded-For` entry, the one that proxy added, and ignores what a client wrote before it; a client that can reach the relay without that proxy could still name its own address. For the limits, IPv6 addresses are grouped by /64, since one client usually holds a whole /64. For Cloudflare Tunnel, follow [the tunnel recipe](TUNNEL.md), which keeps the public entry and a tailnet entry apart.

## Watching it

`-admin-listen 127.0.0.1:9090` serves `/healthz` and `/metrics`. Keep it off the tunnel: nothing outside needs it, and it is the one endpoint that answers without a handshake.

- `/healthz` returns 200 when the database answers, 503 otherwise. `arveil-relay healthcheck` asks it and is what the container's health check runs.
- `/metrics` is Prometheus text: connections, frames, envelopes stored and swept, blobs swept, pairings, notification hints, storage failures and sizes on disk. Totals for the whole relay, with no labels, so scraping it cannot rebuild who talks to whom.

Alert on these three:

| Metric | Alert when |
|---|---|
| `arveil_store_errors_total` | It grows: the database or a file could not be read or written |
| `arveil_last_sweep_timestamp_seconds` | It is more than 15 minutes old (three times the default `-sweep-interval`): expired data is not being removed |
| `arveil_free_bytes` | Less than 1 GiB is left on the volume of the data directory |

`arveil_database_bytes`, `arveil_database_wal_bytes` and `arveil_blob_bytes` say what takes the space. A size the relay cannot read is left out. `/healthz` stays at 200 on a full disk, on purpose: restarting the relay frees nothing, and it can still deliver what it holds.

Each storage failure also leaves one log line, `<operation>: store error (sqlite_code=N)`, with `file=no-space`, `file=permission` or `file=other` when a file caused it. The device is told that the relay failed and tries again later.

Logs are deliberately terse. A refusal says a limit bit, not which address hit it, and enrolments are logged with truncated identifiers.

## Limits

The quotas that matter for storage are per mailbox and per identity, and they only bind once somebody is a member. The pairing rendezvous is the one thing a stranger can touch, so it has its own bounds:

```
-max-conns 256 -max-conns-per-addr 32 -max-pairings-per-addr 4 -pairing-window 10m
```

These are the defaults. Set `-max-conns-per-addr` above what one household needs, or people behind the same address will refuse each other: each device holds one connection while the app is open and, with background notices, another one all day.

A mailbox holds at most 4,000 envelopes and 256 MiB waiting for one device. Beyond that, new ones are refused with 429 and the sender keeps them, until the device reads its mail or the oldest expire. Nobody else is affected: the sender's app goes on with the other mailboxes and tells its user whose device is not collecting messages. If it is another one of theirs, it says to open Arveil on it, or to revoke it.

A refused rendezvous, by the per-address limit or the global cap, is answered with 429. The app then says the server is limiting pairing attempts from that network and to wait up to ten minutes before generating another code, since a retry inside the window is refused the same way. That wording assumes the default `-pairing-window`; keep it at 10m or less, or tell your users. People behind one address, such as a household or a mobile carrier's shared address, share the per-address budget. Other 429s reach the app as a limit reached, not as bad data: the blob quota, the limits on invitations, and a full mailbox when somebody accepts an invitation from its owner. In that last case the invitation stays pending and can be accepted again.

## Backups

The database is the source of truth; the blobs are attachments the clients may no longer have. Back up both while the relay runs:

```
arveil-relay backup -data-dir /var/lib/arveil -out /backups/arveil-$(date +%F).tar.gz
```

The archive holds the realm's private keys. Encrypt it and keep it somewhere the realm cannot reach, so that whoever takes the machine does not take the backups with it.

`backup` checks the archive it has just written and fails if the database or either realm key is missing; `restore` refuses such an archive. The relay creates those keys on its first start only. If one is missing later, it does not start, because a new key would lock out every device: restore the file from a backup.

**Never replace `realm-signing.key` or `realm-noise.key`**, not even as a precaution. Clients recognise the realm by them, and changing the Noise key without locking every device out is not implemented yet. If one leaks, whoever has it can pose as your realm on the network, though not read messages. The way out is a new realm: start with an empty data directory and set up every device again.

Restoring goes into a new directory and never over a live one, because mixing two states would roll back revocations:

```
arveil-relay restore -in /backups/arveil-2026-09-04.tar.gz -data-dir /var/lib/arveil.new
systemctl stop arveil-relay
```

Before replacing the directory, compare both directories' keys at
`server-secrets/realm-signing.key` and `realm-noise.key` without printing their
contents. They must belong to the same realm. Retain ownership and mode 0600.
**Check that the server's clock is right before starting the relay**: on every
start it raises its two counters to the current time, which puts them above
anything clients saw after the backup. One numbers the endpoint list, and
clients refuse a list with a lower number; the other numbers the messages of
each mailbox, and a client never fetches a message numbered below what it has
already read. The relay logs a warning if the clock looks wrong. Do not lower a
counter or clear clients' stored keys or lists.

Relays up to v0.2.0, and builds up to commit `d2417aa`, do not do this. To
restore into one of them, with the relay stopped:

1. Write in the restored `server-secrets/endpoint-sequence` (a decimal integer)
   the highest value it ever had, including starts after the backup. If it was
   lost, recover it before claiming that endpoint refresh works; do not guess.
2. With the clock right, run one of these on the restored `realm.db` with
   `sqlite3`. For schema 7:

   ```
   UPDATE mailboxes SET next_seq = MAX(next_seq, CAST(strftime('%s','now') AS INTEGER) << 20);
   ```

   For schema 5 (v0.2.0), which numbers all mailboxes together:

   ```
   UPDATE sqlite_sequence SET seq = MAX(seq, CAST(strftime('%s','now') AS INTEGER) << 20) WHERE name = 'envelopes';
   ```

   `SELECT MAX(version) FROM schema_migrations;` says which schema it is.

Then swap directories and start the binary compatible with the backup's schema:

```
mv /var/lib/arveil /var/lib/arveil.old && mv /var/lib/arveil.new /var/lib/arveil
systemctl start arveil-relay
```

Restoring an old snapshot is visible to clients rather than silent: a device recovering from its identity kit reports that the realm holds an older manifest than it does (invariant I-08), and members refresh manifests on every sync. That is detection, not prevention.

## Upgrading

Take a backup with the binary that is running, stop, replace the binary, start. Only starting the relay migrates the schema; `backup`, `invite` and `make-owner` never do, and the last two refuse a database at another schema. Keep the previous binary until the family has used the new one, because the database cannot go back to an earlier schema. Between relays at the same schema, going back needs only the earlier binary on the same data: CI rehearses it between this version and `d2417aa`, both at schema 7.

Before a migration, the relay copies the database as it was to `realm.db.pre-v7` in the data directory (the number is the new schema) and logs the path. If it cannot make the copy, it does not migrate or start. The copy holds only the database, so it does not replace the backup. Delete it by hand once the new version has worked for a while: it keeps encrypted messages and metadata that the relay has since removed.

Relay schema 6 renumbers the envelope queue per mailbox and rounds stored times ([ADR-015](adr/ADR-015-delivery-metadata-and-anonymous-sender.md) part 1). Clients keep their cursors and need no update. A relay older than schema 6 refuses the migrated database; going back means restoring the backup taken before the upgrade, and losing what arrived since.

Relay schema 7 adds watch keys for activity notices ([ADR-014](adr/ADR-014-relay-activity-notices.md)). A session subscribed to notices stays open while the device wants it; `-watch-idle` (ten minutes by default) closes one that stops pinging. Each such session counts against `-max-conns` and `-max-conns-per-addr` (32 by default). `/metrics` reports `arveil_activity_subscriptions` and `arveil_activity_notices_total`.

## Personal invitation rollout

See [owner setup and rollout](INVITATIONS.md). The personal invitation implementation migrates relay
schema 4→5 and client profiles 7→8. Back up consistently, rehearse restoration,
deploy the compatible relay first, and promote the intended existing owner by
full identity ID. Do not open newer databases with older binaries. The wider
administration panel is not implemented. Building a binary alone does not establish deployment or package acceptance.
