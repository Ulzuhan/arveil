# Application protocol and flows

**Status:** design draft v0.4. It does not constitute a protocol ready for interoperability or production. [Domain model](DOMAIN_MODEL.md) · [Threat model](THREAT_MODEL.md) · [ADR-008](adr/ADR-008-carrier-independent-transport.md).

*Versión en español: [es/PROTOCOL.md](es/PROTOCOL.md)*

## 1. Layers and responsibilities

```text
Application event
  → MLS (conversation/group, device authentication)
  → independent HPKE envelope for each receiving device
  → versioned CBOR frame inside the device↔realm Noise channel
  → WebSocket over the available carrier: LAN, tailnet, tunnel, Internet
  → optional TLS with WebPKI validation; adds no security to the protocol
```

The Noise channel mutually authenticates device and realm and protects frames, identifiers and API credentials against any intermediary on the carrier, including tunnels and CDNs that terminate TLS. MLS protects content and cryptographic membership. The outer HPKE hides MLS headers and bytes common to all recipients from the relay; by itself it neither authenticates the sender nor provides anonymity. The identity protocol authenticates the keys consumed by MLS, the outer keys and the static Noise key of each device. TLS only helps traverse proxies and middleboxes; no security requirement depends on where it terminates. Channel profile in [ADR-008](adr/ADR-008-carrier-independent-transport.md#technical-profile-of-the-channel).

MLS uses the encoding defined by the standard. Our own signed objects will use a strict deterministic CBOR profile: defined keys, types, limits, integers and byte representation, with no duplicate keys. Signature over protocol context + version + canonical bytes. Parsers reject alternative representations; do not sign reserialized JSON or assume that any Protobuf is canonical.

Candidate cryptographic profile: MLS `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`, the mandatory suite of MLS 1.0 and declared by OpenMLS ([RFC 9420, section 17.1](https://www.rfc-editor.org/rfc/rfc9420#section-17.1)); Ed25519 identity; HPKE X25519/HKDF-SHA256/AES-128-GCM through an RFC 9180-compatible library. No custom primitives or variants are implemented. The exact selection must be validated with test vectors, dependencies and review before freezing v1. No post-quantum security is claimed.

## 2. Versioning and objects

All framing carries `protocol_version`; required capabilities are authenticated inside signed or E2EE objects. An unknown major version or a missing mandatory capability returns incompatibility. There is no negotiation down to plaintext. Maximum lengths are established before allocating memory or interpreting CBOR/MLS.

```text
DeviceCredential {
  version, identity_root_public_key, device_id,
  mls_signature_public_key, transport_noise_public_key,
  envelope_hpke_public_key, validity, allowed_uses,
  root_signature
}

RealmEndpointList {               # signed by the realm signing key
  version, realm_id, sequence, realm_noise_public_key,
  previous_noise_public_key_valid_until,   # not implemented yet
  endpoints[{ kind: lan | tailnet | public | admin,
              url, priority, valid_until }],
  realm_signature
}

DeviceManifest {
  version, identity_id, manifest_sequence, previous_manifest_hash,
  active_credential_hashes, revoked_credential_hashes,
  root_signature
}

DeliveryRequest {                 # visible to the relay
  protocol_version, mailbox_id, delivery_id,
  requested_expiry, hpke_enc, ciphertext
}

InnerPayload {                    # inside HPKE
  version, kind, payload_bytes, padding
}

ApplicationEvent {                # inside MLS
  version, event_id, conversation_id,
  event_kind, author_device_id, client_created_at,
  body, optional_references
}
```

`hpke_enc` is the encapsulation output of the library, not a private key. `transport_noise_public_key` is a static X25519 key of its own, not derived from the signing key. The write capability travels as a frame field inside the Noise channel, never in URLs, HTTP headers, cookies or logs. The HPKE context binds version, realm, mailbox and delivery ID as authenticated information; the exact encoding profile must be fixed. Once the envelope is prepared, the authenticated fields are not modified on a retry. The server may apply a shorter effective expiry and declare it in its response.

`kind` may indicate MLS, device linking or history transfer, but it is not exposed in the outer framing. The identity declared in an event MUST match the leaf authenticated by MLS; `author_device_id` is not trusted on its own. `client_created_at` is informational: it proves neither ordering nor prevents replay.

Text, group title, roster, file descriptors and receipts stay inside the E2EE protection. Event IDs are used for local deduplication; they are not copied into the outer ID shared by all recipients.

## 3. Realm bootstrap and identity

1. The operator initializes the realm signing key, its static Noise key and an independent administrative credential. It publishes an initial `RealmEndpointList`. It creates a single-use invitation with an expiry and a minimal role.
2. The QR embeds the version, the hash of the realm signing key, the initial `RealmEndpointList` or its hash, a bootstrap endpoint and the invitation secret. It is delivered over a trusted channel; a signature from the same server does not make a substituted QR trustworthy.
3. The client opens a Noise channel against the bootstrap endpoint. The handshake only succeeds if the realm's static key matches the one certified by the signing key whose hash the QR carries. During bootstrap the device uses a freshly generated Noise key that will later be included in its credential. TLS, if present, is validated with ordinary WebPKI and does not replace this step.
4. The client creates a local root key and identity or uses an existing one. It generates new device keys and signs its credential/device manifest by unlocking the root key.
5. It consumes the invitation and registers the public materials. Proof of possession of the Noise key is the handshake itself; proof for the other keys is provided by signature inside the frame. Consumed token and new membership are confirmed atomically.
6. It stores the realm, its signing key and the endpoint list; prepares the identity kit and publishes KeyPackages/routes according to permissions. Membership does not yet verify any contact.

The transport session coincides with the lifetime of the Noise channel: there are no reusable session tokens. The realm authorizes the connection by associating the initiator's static key with an active credential of a member; a revoked credential closes the channel. A generic signature over server-controlled bytes with the personal root key is never used.

**Implemented session states (M0.3).** The relay classifies a channel by the initiator's Noise static key: unknown keys open a *provisional* session that may only send `invite_redeem`, `endpoint_list_get` and `ping`; a key bound to an active credential opens a *member* session; a revoked or expired credential is refused before message 2. `invite_redeem` carries the invite token, the signed credential and the first manifest (sequence 1, listing that credential); the relay verifies the root signature, checks that the credential's `transport_noise_public_key` equals the session's static key, and consumes the invite, creates the membership and stores credential and manifest in one transaction.

**Implemented delivery (M0.4).** `mailbox_create` returns a random 16-byte mailbox id with a 32-byte read capability and a 32-byte write capability; the relay stores only SHA-256 hashes of capabilities. `envelope_put` carries mailbox id, write capability, delivery id (1–32 bytes, chosen by the sender), requested expiry, `hpke_enc` and ciphertext; a retry with identical bytes is idempotent, a different body under the same delivery id is a conflict (409), envelopes above 256 KiB plus overhead are refused (413) and a mailbox holds at most 4 000 queued envelopes and 256 MiB (429). `envelope_fetch` pages by an opaque increasing sequence, numbered per mailbox since relay schema 6; a page holds at most 100 envelopes and 520 KiB, so it can be shorter than asked with more waiting, and a client fetches until a page comes empty; `envelope_ack` deletes named envelopes. The effective expiry is rounded down (to a UTC day for lifetimes of two days or more, to the hour or minute below that) and declared in the answer, so the relay database does not keep arrival times to the second ([ADR-015](adr/ADR-015-delivery-metadata-and-anonymous-sender.md) part 1). The outer envelope is HPKE base mode with `info = "arveil/envelope/v1"` and AAD `{version, realm_id, mailbox_id, delivery_id}` in deterministic CBOR; the inner payload is padded to buckets of 256 B, 1 KiB, 4 KiB, 16 KiB, 64 KiB and 256 KiB.

**Implemented attachments (M1.5).** `blob_upload_begin { size }` returns a random 16-byte blob id and a 32-byte read capability; `blob_chunk` appends contiguous chunks of at most 60 KiB to a staging file; `blob_commit { ciphertext_hash, requested_expiry }` verifies size and SHA-256, fsyncs, renames into place and marks the row committed (default TTL 30 days, per-member quota 200 MiB, files up to 25 MiB); `blob_fetch` reads ranges with the capability and answers 410 once expired. A reconciler removes files without a committed row. The client encrypts the whole file with AES-256-GCM under a random FileKey and nonce with `aad = "arveil/file/v1"`, and sends `FileDescriptor { version, blob_id, read_capability, file_key, nonce, ciphertext_hash, size, name, mime }` as a `file` event inside MLS. Receivers verify the hash and the AEAD tag before writing under a sanitized base name.

### Endpoints and carriers

**Implemented formats (M0.2).** The signed list travels as `SignedObject { context: tstr, body: bstr, signature: bstr(64) }` where `signature = Ed25519(u16be(len(context)) || context || body)`, `context = "arveil/endpoint-list/v1"` and `body` is the deterministic CBOR encoding of `RealmEndpointList` (fields `version`, `realm_id`, `sequence`, `realm_noise_public_key`, `endpoints[{kind, url, priority}]`). `realm_id = SHA-256("arveil/realm-id/v1" || realm signing public key)`. The Phase 0 bootstrap string, precursor of the QR, is `arveil-bootstrap:v0:<realm_id>:<signing_pub>:<noise_pub>:<url>` in hex. Frames are `{ id, payload }` in CBOR with the payload externally tagged by variant name; fragments carry a one-byte flag header (bit 0 = last) inside Noise messages of at most 65 535 bytes.

**Implemented links (ADR-012 §1-2).** Joining, linking a device and adding a contact share one payload: the deterministic CBOR map `{version: 1, kind, realm_signing_key, realm_noise_key, url, …}` encoded as base64url without padding, at most 600 bytes, refused before parsing when larger. It travels as the link `https://<base>/<kind>#<payload>` (the default base is `https://arveil.kaicorplabs.com`; the payload sits in the fragment, which no web server receives), as an `arveil:<kind>#<payload>` URL, as a QR code of the link with error correction M, or pasted bare. The client never fetches a link; it reads it, and computes `realm_id` from the signing key instead of trusting a copied one. A `join` payload adds `invitation` (32 bytes); `arveil-relay invite` prints it as `link:` after the `invite:` token and draws its QR on a terminal. Fields a later version adds are ignored; a higher `version` is reported as a newer code. The older strings are still accepted when pasted.

**Implemented opening (ADR-012 §5).** On Android the app declares `https://arveil.kaicorplabs.com/{join,link,contact}` as verified App Links, so a tap on such a link opens the app without loading the page once the site publishes its `assetlinks.json`; both platforms also take the `arveil:` scheme, which the page's "Open in Arveil" button uses (macOS has no universal links without an Apple Developer ID). Only the link's text reaches the app. An invitation fills the enrollment form, a linking code fills "Link with my other device", and a contact card shows who it names; each still waits for the person's tap. A code meant for a device without an identity, opened on one that has one, is refused with an explanation.

A realm is reachable through several access paths at once. The client keeps the `RealmEndpointList` with the highest known `sequence`, rejects rollbacks and invalid signatures, and requests the current list when opening any channel. It orders the endpoints by `priority`, normally LAN, then tailnet, then public, and switches from one to another when the connection or the handshake fails; a wrong or hostile endpoint compromises nothing, because it only produces a failed handshake. Administrative frames are accepted only on endpoints of kind `admin`.

The carrier is not part of the contract: direct LAN, a Tailscale tailnet, port forwarding, Tailscale Funnel, Cloudflare Tunnel or a VPS with TCP passthrough carry the same frames. An intermediary that terminates TLS observes IP, timing, sizes and number of connections; it does not observe frames, identifiers or credentials. The comparison by carrier is in [ADR-008](adr/ADR-008-carrier-independent-transport.md#what-each-intermediary-sees-with-this-design). With several independent relays, each relay has its own list; see [ADR-007](adr/ADR-007-optional-realm-redundancy.md).

## 4. Contact verification and routes

The first contact exchanges root key/fingerprint via QR or a trusted external channel. A contact obtained only from the directory remains "unverified". Changing the root key requires a warning and re-verification; keeping the same name does not preserve trust.

The client verifies the root credential, the current device manifest against its known maximum, proof of possession, validity and key bindings. A lower sequence is rejected; two different manifests with the same sequence constitute a conflict. A signed chain does not guarantee that it is the latest if a server hides updates. Clients share known hashes/maximums over authenticated channels to detect inconsistencies, without promising detection under total isolation.

A `RouteBundle` signed by the device binds its HPKE key, the destination realm or relay identified by its signing key, mailbox, capability and generation. It does not include URLs: the sender obtains them from that relay's `RealmEndpointList`. It is exchanged over a verified or E2EE channel; there is no public address book by default. Distributing a capability authorizes transport, not admission into conversations. V1 additionally requires that deliveries be published over the Noise channel of a member device of the relay: this simplifies quotas and makes the requester's identity visible to the relay. An anonymous delivery profile will require another ADR: [ADR-015](adr/ADR-015-delivery-metadata-and-anonymous-sender.md) proposes one and the conditions to adopt it.

**Implemented verification (M3.2).** The safety number over two identities is eight groups of five digits from `SHA-256("arveil/safety-number/v1" || min(root_a, root_b) || max(root_a, root_b))`, so both sides read the same thing in the same order. It covers identities, not devices: adding or replacing a device leaves it unchanged, and substituting an identity changes it. Verifying pins that identity's root key where routes are stored, so a later route naming a different root for it is refused, whether it arrived in a roster event or by hand.

**Implemented contact cards and requests (ADR-012 §4).** A contact card is the `contact` payload of the links above: the device's route fields (device id, credential hash, root key, mailbox, write capability, HPKE key), 16 random bytes of `secret` kept by the device that made it, and an optional self-description shown but never trusted. "Show my code" makes a card valid for ten minutes, once, and while its screen is open; "Share my contact" makes one valid for 30 days until revoked. Opening a card checks its route against the root-signed credential (§5) and starts a conversation whose first event after the roster is the MLS application event `hello { secret?, name? }`, which older clients drop as an unknown kind. On the receiving side a Welcome opens the conversation as a request; whoever started it is the sender of the first roster that comes from a device with nobody else's leaf below it, not counting those of this person, since other members also send one [before they remove a device](#removal). It is joined without asking when that is this identity, another device of it is already a member, or a contact the person chose (`contacts.accepted`: a saved route, an opened card, an accepted request; contacts from before this change count as chosen). Otherwise it waits for Accept or Decline, saying which shared link it used ("used your link from …") or that it used none; a declined conversation is hidden and what arrives for it is dropped. Conversations are not created with a checkbox any more: verification is either by comparison, from the conversation details, or in person. The side that scans a code in person marks that root verified in person; the side that showed it does so once the hello returns the in-person secret and the sender's route binds to its root-signed credential and to the MLS leaf that sent it. Verification stays a property of the root, recorded with how it was done (`verified_how`).

## 5. MLS groups, KeyPackages and authorization

Each device generates its own standard KeyPackages and keeps the corresponding private material in encrypted storage. They are published in a bounded batch and claimed once through an atomic relay operation. On timeout another package is used; a doubtful one is not reused. A malicious server can replay or exhaust packages: the library, the local state and the limits must handle this without trusting the relay's `consumed` flag.

Identity is carried in an MLS credential with an explicit binding to the device credential. The client checks that the KeyPackage signing key and the leaf match the root authorization. Using a `BasicCredential` with an arbitrary name does not satisfy that validation. The exact binding format is a deliverable of the spike.

**Implemented binding (ADR-012).** Leaves still carry a `BasicCredential` whose name is the device id, so the binding is checked where a route is used rather than inside MLS. Before creating a conversation or adding a device from a route, the client asks the realm with `credential_get { identity_id, credential_hash }` for the credential that identity registered under that hash, and with `manifest_get` for its newest manifest. It uses the route only if the credential verifies under the route's root, hashes to the route's credential hash, names the route's device and envelope key, allows MLS leaf and envelope use, and the manifest verified under the same root lists it active. The claimed KeyPackage must then be signed with that credential's MLS key and name the same device. The realm supplies both signed objects but can forge neither, so a route altered on its way (another envelope key, another hash) is refused before any KeyPackage is claimed or anything is sent. Routes received in a roster event come from members inside the encrypted group and are not re-checked; a custom MLS credential that carries the signed device credential remains future work.

### Creation and enrollment

1. The creator verifies initial identities and devices, obtains KeyPackages and creates the group with a random ID and an authenticated policy.
2. The creating device is designated commit coordinator in the group's authenticated context. Initial policy: enrollments/removals and changes require its approval; silent enrollment through the directory is not allowed.
3. It prepares Add/Commit and Welcome through the library, without activating the new state yet. It resolves and persists acceptance according to the procedure below. Only then does it release the Welcome; it distributes each piece inside individual HPKE envelopes.
4. The receiver validates the identity of the inviter and the members, credentials, policy and MLS material before accepting. The roster is presented to the user.
5. Routes are distributed inside authenticated group events. A new device does not decrypt messages from earlier epochs just by joining; history is a separate flow.

The policy and the identity of the coordinator must be bound to the authenticated MLS state, for example through a mandatory GroupContext extension supported and validated by all clients. The library API must allow inspecting a commit and its effects before making it durable. If it does not allow enforcing that policy safely, adoption is blocked and the design is revisited; we do not pretend that MLS enforces it automatically.

### Changes, ordering and partitions

The prototype profile allows a single coordinator per group to serialize commits; its suitability for V1 still has to be validated. It is not accepted that any member produces arbitrary commits, nor that the coordinator's have anything that it did not decide.

**Implemented committer rule (M2.4).** The fixed coordinator is replaced by a deterministic successor, resolving [v0.3 review §3.1](REVIEW-v0.3.md#31-single-commit-coordinator). The `GroupPolicy` GroupContext extension (type `0xF000`, version 2) carries the creator's leaf for the record; the rule every member applies is that the authorized committer is the **lowest leaf that is not known to be revoked**. A device may displace the leaves below it only by removing them in the same commit, and only when each of them was revoked by a manifest that member verified under that identity's own root. The question is about the member of that group: what another conversation says about the same device id, under another identity, does not count. There is no election and no relay sequencing: losing the group's creator no longer means recreating the group. A member that has not yet seen the revoking manifest does not apply the successor's commit, which [waits at the relay](#what-a-client-does-with-each-envelope) until this member has that manifest, rather than trusting the commit's own claim.

**Implemented changes of a revoked device.** What a device changed before its revocation still counts, and neither the change nor the relay proves which came first. So whoever knows of the revocation does not apply such a change on arrival: it [waits at the relay](#what-a-client-does-with-each-envelope), and any other valid change of that epoch, such as the one that removes the device, goes first. The next authorized committer decides, once it has checked in that sync the device list of everybody in the conversation. It applies the change in two cases:

- Another member of that epoch, not known to be revoked, wrote or changed something after it. Whoever knows of a revocation pauses sending while that leaf is in the group, so that member followed the change without knowing of it. The word of the device that made the change does not count, nor that of anybody it added, nor that of a device whose route has not arrived, since there is no way to tell if it is revoked.
- All that the change does is remove devices known to be revoked.

It never applies one that removes anybody else. The other members go where the next committer goes: once they have checked the same lists, they apply the change if they have something that it wrote or changed after it. This has limits:

- Until the next committer writes or changes something after the change, the others do not read what was written after it. If the next committer knows of the revocation, all that it can do there is remove the device, [once it has nothing to wait for](#removal). If the change expires at the relay before that, the others cannot go on in that conversation and need a new one.
- If the next committer removes the revoked device without having applied its change, the rest do not read what was written after that change, and whoever did apply it is left apart and [is told so](#what-a-client-does-with-each-envelope). A device that only that change added does not receive the removal: it stays paused, without that notice, and needs a new conversation. It is therefore better to revoke a device once the others have read the last members that it added. Whoever replaces a device and wants to keep what it did last should first run `chat sync` on the device that will do the revoking, since from the revocation on that one no longer follows those changes by itself. A lost device should be revoked at once.
- If the leaf of the revoked device was already given to another one when an old change of the first arrives, the conversation says that messages were lost, although none were.
- What a member writes after a change is a sign of when it was made, not a proof. A member that agrees with whoever holds the revoked device can make the next committer accept somebody that this device adds, but not a removal of anybody.

**Implemented content of a change.** A commit adds members, removes them or only renews the committer's keys, and it carries its own proposals. Every member refuses one that names a proposal sent before it, or that has one of any other kind: update, pre-shared key, reinitialization, external join, group context extensions or a custom type. It does so whoever the committer is, so the policy of a group stays as it was created. No client sends a proposal on its own. One that arrives is refused and is not kept with the group, because MLS would put it in the committer's next change and, until then, would let no member that has it write.

**Preparation and acceptance:** generating a Commit is not the same as accepting it, nor does it authorize sending its Welcome. Persist the pending candidate, select the canonical commit per epoch and merge afterwards; release the Welcome only once acceptance is established. This is distinct from advancing the ratchet when encrypting application messages. [RFC 9420, section 14](https://www.rfc-editor.org/rfc/rfc9420#section-14).

In our prototype, the coordinator keeps a durable and irrevocable selection per `(group_id, parent_epoch)` under local exclusion and without clones of its state. Preparing a candidate, recording the selection and activating the state are recoverable steps; a crash resumes that same selection. Relay acceptance only certifies storage, not MLS validity. If unique selection cannot be demonstrated or a conflict appears, it pauses; another branch is not chosen after its keys have been used. The specific atomicity depends on the provider and must be tested.

A bounded local log of authenticated commits and checkpoints is kept for offline devices. The server does not identify them as group control. Application messages are ordered by MLS state and local reception sequence; no global total ordering of messages or Matrix-style state resolution is offered.

A repeated valid commit is deduplicated. A message from a future epoch waits at the relay, [within limits](#what-a-client-does-with-each-envelope), until the missing commits are obtained. If they are definitively missing, a rejoin with new keys is required; never skip epochs by inventing state. Messages from old epochs are only accepted within the explicit window of retained secrets and according to the revocation policy.

Two incompatible commits for the same parent trigger `fork_suspected`: stop sending, preserve evidence and verify with participants. The prototype does not do all of that yet: it refuses what comes from the other branch and [the conversation says that messages were lost](#what-a-client-does-with-each-envelope), but it goes on sending. The coordinator cannot undo a commit already used to send messages by rolling back locally. Loss of the coordinator still allows sending application messages in a valid state, but blocks membership changes; recovery in the initial profile consists of creating a new group with re-verified participants and keeping the previous one as an archive. There is no automatic election. This limitation must be visible in the UI.

**Removal of the coordinator:** MLS requires that a remaining member remove whoever leaves. Since the profile restricts who can make commits, it does not resolve the removal of the coordinator itself within the same group. The conservative decision for the prototype is to create a new group without that device, re-verify participants and archive the previous one; a revoked coordinator never authorizes its own recovery. A cooperative role handover requires separate design and testing. [RFC 9750, section 6.1](https://www.rfc-editor.org/rfc/rfc9750#section-6.1).

**Rejoin:** V1 does not accept external commits or automatic rejoins using only GroupInfo delivered by the relay. Authorized Add/Welcome or a new verified group is used. The RFC warns of the risk of recovering against stale server state; that operation could reintroduce compromised members. [RFC 9750, section 5.3](https://www.rfc-editor.org/rfc/rfc9750#section-5.3).

## 6. Durable delivery and retries

```mermaid
sequenceDiagram
  participant A as Core A
  participant L as Local database A
  participant R as Go relay
  participant B as Core B
  A->>L: Transaction: event + new MLS state + ciphertext/outbox
  L-->>A: Durable commit
  A->>R: Individual envelope + capability + delivery_id
  R->>R: Insert into SQLite queue and commit
  R-->>A: Accepted by relay, effective expiry
  B->>R: Fetch from cursor
  R-->>B: Pending envelopes
  B->>B: Validate and persist state/event/deduplication
  B->>R: ACK of specific IDs
  B-->>A: E2EE receipt through the normal delivery flow
```

The fan-out includes the sender's other devices, in addition to the devices of the other members. The sending device keeps its own event from the send transaction; it does not attempt to decrypt its own MLS message as if it were another receiver. The routes and roster used belong to the known authenticated state, and a missing route remains as a visible pending delivery.

The transport semantics are **at least once**. The visible result must be idempotent thanks to persistence and deduplication. Distributed exactly-once is not promised.

- A retry of `(mailbox_id, delivery_id)` with the same bytes returns the existing acceptance; with a different body it yields a conflict.
- Network retries reuse the persisted envelope. If re-encryption for a new epoch is needed after an explicit recovery, a new event is created that references the previous one and keeps the possibly uncertain outcome visible.
- The mailbox ACK only means that the receiver took durable custody, or that the envelope is of no use to it. The UI does not equate it with reading. An envelope that still waits for something is neither acknowledged nor stored in the profile: it stays at the relay until it can be read or it expires.
- The realm sends a `mailbox_wakeup` frame over the channel to announce availability; fetching allows recovering lost notices. Every sync starts at the beginning of the queue, which only holds what was not acknowledged, so it also reads what a relay restored from a copy brings back. The cursor is the position within one sync, not a proof of group ordering.
- Content deleted by the user is not resent without an explicit policy. TTL and a missing ACK leave an expired/unknown state, not "delivered".

### What the sender does with each answer

Each mailbox goes its own way: what happens with one keeps neither the others from their envelopes nor this device from reading its own mail.

| Answer of the relay | Result |
|---|---|
| Accepted | The sender records the effective expiry and goes on with the next envelope |
| 403, write capability rejected | It tries the other capabilities that its conversations give for that mailbox. If all of them are rejected, the envelope is `undeliverable` |
| 409, another body under that delivery ID; 410, gone; 413, too large | The envelope is `undeliverable`, since the same one would get the same answer. The next one goes on |
| 429, full mailbox; any other error, such as 500 | The envelope waits, and so do the next ones for that mailbox: none may arrive before the group change it needs. The next sync tries again, in the same order |
| None: no route is known for that mailbox | They wait in the same way, until a route arrives |
| None: the sender knows that the device with that mailbox was revoked | The relay is not asked, whether or not it knows it too. The envelope is `undeliverable` |
| 401, not a member; lost connection | Nothing more is asked on that connection, and everything stays queued |

An application says whose mailbox is full, once per operation: its device has stopped reading its mail. For another device of the same person, it also says where to revoke it.

The relay may also refuse the other parts of a sync: publishing a revocation, giving the device lists, or keeping key packages. The sync says which, goes on to read the mailbox, and the next one tries again. Without the device lists, a group change that this device cannot explain waits for them, and a revoked device whose list is missing is not taken out. A list that is older than the known one or contradicts it counts as an answer, and changes nothing. When this device learns of another one while it reads the mailbox, it asks in the same sync for the list of the identity that has it: before it applies the next change of that conversation or, if there is none, once the mailbox is read. Then it tries again what waits and reads what has arrived meanwhile, until there is nothing new. It does so up to 16 times, and leaves the rest for the next sync. It asks only about itself and whoever has a device in a conversation that it can use and that was not declined. A route alone puts nobody in a conversation.

### What a client does with each envelope

An envelope is applied, refused or left waiting, and none of the three keeps the next one from being read. A refused envelope is recorded and acknowledged, so the relay deletes it. One that waits stays at the relay, and every sync tries it again.

| Envelope | Result |
|---|---|
| Valid message, group change, invitation, route list or device list | Applied |
| Delivery ID already recorded | Acknowledged again, with no other effect |
| Device list already superseded; unknown kind of event; message of a declined conversation | Read, with no effect, except that such a list can say that [a device can go out](#removal) |
| Envelope that does not open, or that holds something other than an MLS message; content that cannot be read | Refused |
| Invalid signature; message that MLS cannot process; key already used; message of this same device; epoch whose keys are no longer kept | Refused |
| Invitation whose one-time key this device no longer has, to a conversation it is already in, or whose identifier is not 32 bytes long; message of an unknown conversation with such an identifier | Refused; the conversation it already has does not change |
| Device list with the number of another one, that does not follow the last one, or not signed by its identity | Refused |
| Message that skips more than 1,024 messages of the same device | Refused, and the conversation says once per epoch that messages were lost |
| Message of an epoch whose keys are kept, or group change of the present one, that was made with other keys; group change of an epoch already left that this device should have followed instead of the one it did | Refused, and the conversation says once per epoch that messages were lost: part of the group went on along another branch |
| Proposal on its own; group change that names one, or that has [anything but members to add or remove](#changes-ordering-and-partitions) | Refused |
| Any other group change that the group policy does not allow, including one that skips this same device | Refused, if in this sync the relay answered with the device list of everybody in the conversation; otherwise it waits, since a revocation may be missing |
| Group change from a device that has below it the leaf of another device not known to be revoked | Waits for the device list that revokes that one |
| Group change from a device known to be revoked | Waits until it is known [whether it still counts](#changes-ordering-and-partitions), or until another change of that epoch is applied |
| Message of a later epoch | Waits for the group changes before it |
| Message of an unknown conversation | Waits for its invitation |
| Device list of an unknown identity | Waits for the route of one of its devices |
| Any of a conversation whose saved state this device cannot use | Waits, and the other conversations go on |
| Any, when this device cannot read or write its own store | The sync ends with that error, and the envelope is not acknowledged |

When something is applied that an envelope was waiting for, that envelope comes in at once, before the next one in the queue and starting with the oldest, so that the history keeps the order of the queue.

Whoever knows a route can send useless envelopes to it, so refusing them does not notify anyone: the application only counts them. What waits has these limits:

| Scope | Limit |
|---|---|
| Each conversation of the profile | 500 envelopes or 16 MiB |
| Of those, the ones that wait for a route or a device list, or are changes of a revoked device, which every sync opens again | 64 envelopes |
| Each unknown conversation | 64 envelopes |
| All unknown conversations together | 128 envelopes |
| The whole mailbox | 800 envelopes or 64 MiB |

Beyond a limit, the oldest envelope of the conversation that holds the most in that scope is refused, so that none loses its envelopes because of another that holds more. The 64 oldest group changes of each conversation of the profile go only when that conversation has nothing else waiting, because without one of them this device cannot go on in the group. If the refused envelope belongs to a conversation of the profile, the conversation says that messages were lost.

The notice of lost messages names who wrote them only for a message of the present epoch that skips too many, and only if every other device in the conversation is known to belong to one same person.

### Channel frame catalog

All operations are CBOR frames with a `frame_id` inside the Noise channel; the realm responds with a correlated result frame. There are no HTTP routes: the only URL is that of each endpoint's WebSocket. Noise messages have a maximum of 65,535 bytes; larger frames, such as envelopes and blob chunks, are fragmented with a bounded reassembly limit.

| Frame | Authorization | Result/invariant |
|---|---|---|
| `invite_redeem` | Invitation + possession signatures | Single consumption and atomic enrollment |
| `endpoint_list_get` | Established channel | Current signed list; the client validates sequence and signature |
| `device_credential_put` | Channel + root signature | Never replaces another root key nor resurrects a removed credential |
| `manifest_put` | Channel + root signature | Increasing sequence on an honest server; final validation on the client |
| `key_packages_publish` | Device channel | Bounded batch associated with that device |
| `key_packages_claim` | Authorized member | Atomic consumption; a package does not yet equal a trusted identity |
| `credential_get` | Authorized member | Signed credential an identity registered under a hash, or empty; the client verifies it under the root it holds |
| `mailbox_create` | Device channel | Mailbox and separate capabilities |
| `envelope_put` | Channel + write capability | Durable commit, idempotency and quota |
| `envelope_fetch` | Owner + read capability | Page bounded by count and by bytes, opaque cursor; the queue is read when a page is empty |
| `envelope_ack` | Owner + read capability | Idempotent ACK over specific IDs |
| `blob_upload_begin` / `blob_chunk` / `blob_commit` | Channel + quota | Fragmented staging upload with limits and explicit confirmation |
| `blob_fetch` | Blob read capability | Encrypted bytes of the complete object, fragmented |
| `watch_key_set` | Device channel | Registers, replaces or removes the device's watch key ([ADR-014](adr/ADR-014-relay-activity-notices.md)) |
| `mailbox_watch` | Device channel or watch session | Subscribes the device to activity notices; `Ack` |
| `mailbox_wakeup` (server → client) | Receiver's channel | Activity notice, not a source of truth; frame id 0, padded |
| `admin_*` | `admin` endpoint + administrative credential | Rejected on any other endpoint |

Still to be frozen: the rotation/revocation frames, complete manifests and orderly channel shutdown. Their obligations are described, not an implemented API. Expected errors: unsupported version, unauthorized, idempotency conflict, quota, expiry and retry due to saturation; without including capabilities or ciphertext in the error text.

## 7. Attachments

The client generates a random FileKey per file. V1 proposes AEAD encryption of the whole file through a reviewed library and a 25 MiB limit; cryptographic chunking/resume is deferred. Nonces are not improvised per chunk index. If a streaming format is adopted, it will require separate specification and review.

After encrypting, it uploads the bytes to staging; the server confirms the object only when its length and persistence are consistent. An atomic rename and the DB transition need durable ordering and orphan reconciliation after a crash: there is no automatic transaction between SQLite and the filesystem.

The E2EE descriptor contains the format version, suite, blob ID, read capability, FileKey, required nonce/parameters, hash of the ciphertext, sizes, original name and MIME type. The receiver verifies limits, hash and authentication before opening or generating previews; a hash without MAC/AEAD is not sufficient. It never auto-executes downloaded content.

The relay may learn the encrypted size and access times. There is no deduplication by plaintext hash. An expired blob is not recovered from the message; only from a client or archive that retains it.

**Implemented resumption (M3.3).** `blob_resume` reports how much of a staging blob the realm holds, to its owner only. The client keeps the blob id, file key and nonce, so a resumed upload re-encrypts to exactly the same ciphertext and continues from that offset; the realm still refuses to overwrite bytes it already has. A downloader accumulates ciphertext in a partial file beside the target and writes the file itself only after the whole ciphertext passes its hash and its AEAD tag.

**Implemented notification hint (M3.4).** A device may register one http(s) endpoint, which the realm pokes with a fixed marker when that device's mailbox goes from empty to non-empty: no sender, no size, no conversation, no identifier, nothing appended to the URL, no retries, and only that transition, so the endpoint cannot count messages. It is optional; with none configured nothing is sent and nothing is stored. The realm learns nothing new, and the endpoint learns that it was poked and when. [ADR-014](adr/ADR-014-relay-activity-notices.md) replaces this hint with `mailbox_wakeup` over the channel and retires it once clients stop using it.

**Implemented activity notices (ADR-014, protocol part).** A member session registers a watch key with `WatchKeySet { key }` (32 bytes; an empty key removes it). The key may be neither a transport key nor another device's watch key, and it is forgotten when the device's last active credential is revoked. Everything about it is keyed by identity and device id together, and the realm refuses a credential whose device id already belongs to another identity, since a device id is signed only by its own root. Subscribing re-checks the key and the credential, and so does every notice. A Noise session whose static key is a registered watch key is a watch session: it may send `Ping`, `EndpointListGet` and `MailboxWatch`, and any other frame is refused (403). `MailboxWatch` subscribes the session's device and is answered `Ack`; the relay then sends `MailboxWakeup`, a unit frame with id 0, when a mailbox of that device holds mail it has not been given yet (new mail after it has read everything, or more waiting when it acknowledges a page), and at once if mail is already waiting. A device has one subscription per kind of session, member and watch, and both are told: a newer one replaces the previous of its kind, and a replaced watch session is closed, as is one whose device is revoked. Every frame of a watch session and every notice is padded to 256 bytes with a top-level `pad` field that decoders ignore. A member session may subscribe too, keeping all its other frames. A subscribed session may stay silent for `-watch-idle` (ten minutes by default). `arveil watch` exercises the path from the command line. The Android service and the macOS subscription are separate increments.

## 8. Adding, removing and recovering devices

### Enrollment with a surviving device

The new device generates its keys and shows a linking QR with ephemeral material, nonce and expiry. The administration device scans it and verifies the transcript; it establishes an authenticated channel through an existing, reviewed protocol. The specific choice of protocol remains open and blocks the implementation of production pairing.

The user unlocks the root key to sign the new credential and the next device manifest, without transmitting the root key to the new device. The public keys are registered. Each group accepts an explicit Add; the new device receives keys for new epochs, not a clone of the previous device's state. An ordinary device without the root key can transfer history to an already authorized device, but cannot sign its enrollment.

**Implemented linking (M2.1, M2.2).** Until the pairing protocol of Phase 3 exists, the transcript is replaced by two strings the user copies over a channel they already trust. `device request` prints `arveil-link-request:v0:<device id>:<mls key>:<noise key>:<hpke key>` and keeps every private half on the new device. `device authorize`, on the device holding the root, signs a credential for exactly those keys and manifest N+1 listing it active, publishes both to the realm and prints `arveil-link-grant:v0:<hex CBOR {credential, manifest, root_public}>`; no private material travels. `device link` accepts the grant only if the credential names its own keys, verifies under the grant's root, and the manifest lists it active. The realm registers a credential only when the newest manifest it holds already lists it, and logs the enrollment, so a new device is never silent.

**Implemented pairing (M3.1).** The copied grant is replaced by a live channel. The realm brokers a rendezvous it cannot read: `pair_begin` returns a random `pair_id` with a bearer capability and an expiry; `pair_put` and `pair_get` move three write-once slots of at most 8 KiB, for ten minutes, with a bound on how many rendezvous exist at once. Those bounds exist because a session that is not yet a member may open one, which is the only unauthenticated write surface in the protocol.

The new device prints `arveil-pair:v1:<realm>:<pair_id>:<capability>:<static key>`, the code the user carries to the other screen. The administration device is the Noise `IK` initiator, so the code itself authenticates the responder's key; the new device answers with its four public keys inside message 2, and the administration device refuses to sign a transport key other than the one it just handshook with. Both derive eight digits from the handshake hash as `SHA-256("arveil/pair-sas/v1" || h) mod 10^8`. That number is not a secret and not a password: the new device stores the grant as pending and applies it only when the user confirms the two screens agree, so anything in the middle is visible before it matters.

**Implemented linking by link (ADR-012 §3).** The roles are reversed. The device that holds the root opens the rendezvous from its member session, generates a one-time X25519 key and shows a `link` card (realm, `pair_id`, capability, that key and the rendezvous expiry) as a QR code or link. The new device reads it, and is the Noise `IK` initiator towards the one-time key with its own transport key; message 1 carries `LinkHello { keys, description }`, its four public keys and a self-description shown but never trusted. The root device refuses keys whose transport key is not the handshake's static, answers message 2, and both show the same eight digits. Nothing is signed then: only when the person confirms on the root device ("Link Pixel 8?") does it sign the credential and manifest N+1, publish them and seal `LinkAnswer::Granted(grant)` in the last slot; a refusal seals `LinkAnswer::Declined`, so the new device stops at once. A new device that read the card with its camera applies the grant as it arrives, since the key it answered was authenticated by sight and `IK` binds it; one that got the card through another app also asks the person to confirm the number. The realm cannot answer on its own behalf, because the one-time key never reaches it. Whoever answers a photographed card first takes the write-once slot: the real device fails visibly ("another device already answered this code"), and the root device shows a device the person declines. The same confirmation now gates the older flow: answering an `arveil-pair:v1` code shows the number, and the credential is signed only after the person confirms it.

Routes carry the device: `arveil-route:v1:<identity id>:<device id>:<credential hash>:<root key>:<mailbox>:<write capability>:<hpke key>`, and the identity id must derive from the root key in the route. A route whose HPKE key cannot be used to seal an envelope is not valid. One MLS leaf, one mailbox and one route per device; a message fans out to every device of every member, one's own included, and to nobody else. Of the routes that a `roster` event brings, a client keeps only those of the devices that are members when it applies it. If several give a different write capability for the same mailbox, it tries first those of present members, and among them leaves for last those of a conversation that waits for an answer.

### Removal

1. The root key signs a new device manifest that revokes the credential.
2. It is published to contacts and groups over authenticated routes; sessions are closed and affected mailboxes/capabilities are invalidated on an honest server.
3. Each group processes a Remove of all affected leaves and a valid commit. Whoever knows about the revocation pauses sending until then.
4. Shared routes/capabilities that the device may have known are rotated. This limits transport abuse; it does not erase secrets already copied.

**Implemented removal (M2.3).** `device revoke` signs manifest N+1 without that device, saves it and publishes it before it touches any conversation, so that none of them keeps the relay from refusing the device. It then goes on like any other sync, without downloading files: it sends what was waiting, reads the mailbox and sends the manifest as a `manifest` event inside every conversation that was not declined. The relay marks the credential revoked and revokes every capability of the mailboxes that device owned, so its handshake and its mailbox stop working at once. Members accept a manifest only under the root they already stored for that identity and only if it advances the sequence they know; `chat sync` also pulls the newest manifest of each identity with a device in a conversation from the realm, so a group that has not carried the manifest yet and a realm that hides versions each catch the other. The realm is asked first, so a conversation may carry a manifest older than the one already known: once its signature is verified, it is read and changes no mark, and what comes after it is processed. When the realm itself offers an older one, it is not applied and `chat sync` says so. A manifest decides only about the devices of the identity that signed it, in every conversation where they are; the same credential hash or device id under another identity is not affected. For a contact, a marked credential that the last known manifest did not list as active keeps its mark, even if a later one does; any other that the manifest lists as active has none, also when an already known manifest is read again. For one's own devices, what any stored manifest revoked stays revoked. A revoked device receives nothing more, and members that are not the committer pause sending, with a visible reason, until an epoch without that leaf. Envelopes already queued to a refused mailbox become `undeliverable`; they are never retried and never shown as delivered.

**Implemented commit of a removal.** The authorized committer removes the leaf at the end of a sync that has read the whole mailbox, because a change made on top of another one still unread would divide the conversation. Whoever a device list revokes may also have changed the conversation just before, so the sync reads until a page comes empty after the last list that it asked for, and the removal uses no list that came later. When it belongs to the same person as the revoked device, its sync does it by itself, whether or not it is the device that signed the revocation. When it belongs to somebody else, that person does it with `chat remove`, which reads the mailbox first.

- One commit removes every device known to be revoked in that conversation, whoever it belongs to, since the committer rule does not accept one that leaves a revoked leaf below. It only takes out the devices of the identities whose list was checked in that sync. If the list of one with a leaf below the committer's could not be checked, nothing is removed. `chat remove` does not need the list of whoever has the device that it names, and takes out that one and the others of the same person that are known to be revoked; the rest of this rule holds for it too. In a conversation that was declined, which a sync does not ask about, it asks for the lists itself.
- The routes of the members go before the commit, in a `roster` event. Somebody who joined without receiving them does not know whose that device is, and would refuse the commit.
- A conversation that cannot be used or changed does not stop the others. The sync says which one was left undone, and the next one tries again.

The removal waits while this device has a change by the revoked one that nobody has confirmed but [could still count](#changes-ordering-and-partitions). To know whether it counts, it needs the device lists of everybody in the conversation, whoever signed the revocation; if one could not be checked, the sync says that the conversation was left undone. With them, a device that did not sign the revocation also waits for the one that did, which sends the list to the conversation. If that one had followed the change, the list itself confirms it; if not, the revoked device goes out as soon as the list arrives; and if it follows the change later, it sends the list again from there. The list counts even if there is a newer one, as long as it revokes that device, and not if somebody else repeats it. That it came is kept in the profile, so it can arrive before the change or in a sync that is cut. The wait also ends when another member confirms the change or when it expires at the relay, and `chat sync` says that it goes on. So when the device that signed the revocation is not in that conversation, it can last as long as the relay keeps that envelope, up to 30 days. `chat remove` does not wait for that device, but it does need the lists while such a change is waiting.

**Implemented recovery (M2.5).** With every device lost, the identity kit is the authority. A clean client restores the root, signs a credential for its new device and a manifest that revokes every credential the chain listed, and sends `recover_identity { credential, manifest }` on a provisional session: the only way to become a member without an invite. The realm checks that the credential binds that session's Noise key, that the root is the one it stored for the identity, and that the manifest advances the chain it holds; it never rolls back. The reply carries the sequence the realm held **before** the call, so a realm restored from an older snapshot is reported to the recovering device (invariant I-08) instead of being believed. A kit older than the realm is refused with the same honesty: continuity then needs a surviving device or a contact.

Revoking in the directory does not replace the MLS step. An isolated device that does not yet know about the revocation has no guaranteed global freshness.

### Total loss or client rollback

The identity kit allows decrypting the root key on a clean client with a high-entropy recovery secret. New device keys and a new device ID are generated. The most recent device manifests are compared against surviving devices/contacts; if the server hides versions and there is no trusted source, recovering continuity requires external verification, not overwriting the directory with a guessed version.

Lost devices are revoked, the new state is published and a rejoin or a new group is requested. Active MLS sending secrets are not restored from an old snapshot: it could reuse generations or ignore revocations. The history archive is imported as separate historical records and not as the authority over the current state.

## 9. History transfer and archive

Two already authorized devices agree on an ephemeral authenticated channel and verify the recipient. The user selects conversations, period and files; the source produces a manifest and encrypted records. The destination verifies integrity, origin and duplicates before importing. Historical receipts are not presented as new events nor resent to other members.

A history backup is a versioned and authenticated archive, encrypted with its own random secret; it is stored outside the single server/device if disaster recovery is sought. The archive format and library will be selected before implementing. Human-chosen passwords do not replace high-entropy keys by default; if allowed, they will require a reviewed KDF and parameters.

The identity kit and the history backup have separate keys and contain neither active MLS material nor private keys of messaging devices. A copy of the root key retains the power to authorize: its risks are explained to the user. Availability of backups on the realm is optional and does not turn the operator into a recovery authority.

**Implemented format (M2.5).** Both files are `age` with an X25519 recipient, as recommended by the [v0.3 review](REVIEW-v0.3.md); the secret handed to the user is the age identity itself, high entropy by construction, so no password KDF is involved. The kit holds `{version, root_seed, identity_id, manifest_sequence, latest_manifest, exported_at}` and the archive holds `{version, identity_id, exported_at, records[]}`, each record being `{group_id, event_id, kind, body, created_at, file_name, file}` in deterministic CBOR. Imported records land in their own table: they are shown as archived history, are never re-sent, never become new events and never restore an epoch (invariant I-07). Re-importing the same archive changes nothing.

**Implemented storage (M2.6).** The client database is opened through SQLCipher with a 32-byte raw key, which covers the identity and root seed, the MLS provider's tables, the outbox, the inbox, the events and the WAL. A human-chosen password is refused rather than stretched. Without a key the file is plain SQLite and the client says so.

## 10. Gates before declaring v1

Fix schemas and limits, suites and providers, the channel's Noise pattern and suite, the frame fragmentation format, the bootstrap/pairing transcript, the MLS policy extension, the AEAD profile for files/archives, epoch retention and revocation behavior. Verify the acceptance criteria of [ADR-008](adr/ADR-008-carrier-independent-transport.md#acceptance-criteria) with at least one carrier that terminates TLS. Create cross-client test vectors and an adversarial corpus. Verify network loss at every step of enrollment, commit, delivery, ACK, blob and recovery. The review must cover the application layers and their metadata in addition to MLS.

Primary references and review scope: [README](README.md#references-and-traceability).

## Personal invitation frames (implemented, October 1, 2026)

[INVITATIONS.md](INVITATIONS.md#wire-contract) defines the exact CBOR variants,
fields, limits and errors for `InvitePolicyGet`, `InviteCreate`, `InviteList`,
`InviteGet`, `InviteRevoke`, `InviteAccept` and `KeyPackagesClaimOnce` and their
replies. These use ordinary authenticated member channels and current owner
membership, not the proposed separate administrative credential/endpoint.
Personal join v2 is explicit; legacy v1 and `InviteRedeem` remain compatible.
