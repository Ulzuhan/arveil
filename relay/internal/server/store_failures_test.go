package server

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/fxamacker/cbor/v2"

	"github.com/Ulzuhan/arveil/relay/internal/channel"
	"github.com/Ulzuhan/arveil/relay/internal/identity"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

// signed encodes body as a client's root signs it.
func signed(t *testing.T, root ed25519.PrivateKey, context string, body any) []byte {
	t.Helper()
	b, err := cbor.Marshal(body)
	if err != nil {
		t.Fatal(err)
	}
	out, err := cbor.Marshal(identity.SignedObject{Context: context, Body: b,
		Signature: ed25519.Sign(root, identity.SigningInput(context, b))})
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func testCredential(root ed25519.PrivateKey, device, transport []byte) identity.DeviceCredential {
	return identity.DeviceCredential{
		Version:                 identity.CredentialVersion,
		IdentityRootPublicKey:   root.Public().(ed25519.PublicKey),
		DeviceID:                device,
		MLSSignaturePublicKey:   bytes.Repeat([]byte{0x22}, 32),
		TransportNoisePublicKey: transport,
		EnvelopeHPKEPublicKey:   bytes.Repeat([]byte{0x55}, 32),
		Validity:                identity.Validity{NotAfter: uint64(time.Now().Add(time.Hour).Unix())},
		AllowedUses:             identity.UseMLSLeaf | identity.UseTransport,
	}
}

// brokenRig is a relay whose database stopped answering after a device joined.
func brokenRig(t *testing.T) (*watchRig, *session, *bytes.Buffer) {
	t.Helper()
	r := newWatchRig(t)
	var logged bytes.Buffer
	r.srv.Logger = log.New(&logged, "", 0)
	blobs, err := r.db.Blobs(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	r.srv.Blobs = blobs
	r.db.Close()
	return r, &session{remoteStatic: r.static.Public, device: &store.Device{
		CredentialHash: r.cred, IdentityID: r.id, DeviceID: r.device, Status: "active"}}, &logged
}

func TestAStoreFailureIsAnsweredAsOneAndLoggedOnce(t *testing.T) {
	r, member, logged := brokenRig(t)
	_, root, err := ed25519.GenerateKey(nil)
	if err != nil {
		t.Fatal(err)
	}
	transport := bytes.Repeat([]byte{0x44}, 32)
	credential := signed(t, root, identity.CredentialContext, testCredential(root, bytes.Repeat([]byte{0x11}, 16), transport))
	manifest := signed(t, root, identity.ManifestContext, identity.DeviceManifest{Version: identity.ManifestVersion,
		IdentityID: identity.IdentityID(root.Public().(ed25519.PublicKey)), ManifestSequence: 1,
		ActiveCredentialHashes: [][]byte{identity.CredentialHash(credential)}})
	stranger := &session{remoteStatic: transport}
	key := bytes.Repeat([]byte{7}, 32)
	for _, tc := range []struct {
		operation string
		as        *session
		p         channel.Payload
	}{
		{"envelope put", member, channel.Payload{Kind: channel.KindEnvelopePut, MailboxID: r.mailbox.MailboxID,
			WriteCapability: r.mailbox.WriteCapability, DeliveryID: []byte("d"), HpkeEnc: []byte("e"), Ciphertext: []byte("c")}},
		{"envelope fetch", member, channel.Payload{Kind: channel.KindEnvelopeFetch, MailboxID: r.mailbox.MailboxID,
			ReadCapability: r.mailbox.ReadCapability}},
		{"envelope ack", member, channel.Payload{Kind: channel.KindEnvelopeAck, MailboxID: r.mailbox.MailboxID,
			ReadCapability: r.mailbox.ReadCapability, DeliveryIDs: [][]byte{[]byte("d")}}},
		{"credential put", member, channel.Payload{Kind: channel.KindCredentialPut, Credential: credential}},
		{"manifest put", member, channel.Payload{Kind: channel.KindManifestPut, Manifest: manifest}},
		{"notify hint set", member, channel.Payload{Kind: channel.KindNotifyHintSet, URL: "https://example.org/x"}},
		{"pairing begin", stranger, channel.Payload{Kind: channel.KindPairBegin}},
		{"pairing access", stranger, channel.Payload{Kind: channel.KindPairPut, PairID: key, Capability: key, Slot: "a", Data: key}},
		{"pairing access", stranger, channel.Payload{Kind: channel.KindPairGet, PairID: key, Capability: key, Slot: "a"}},
		{"identity recovery", stranger, channel.Payload{Kind: channel.KindRecoverIdentity, Credential: credential, Manifest: manifest}},
		{"manifest get", member, channel.Payload{Kind: channel.KindManifestGet, IdentityID: r.id}},
		{"credential get", member, channel.Payload{Kind: channel.KindCredentialGet, IdentityID: r.id, CredentialHash: r.cred}},
		{"watch key set", member, channel.Payload{Kind: channel.KindWatchKeySet, WatchKey: key}},
		{"blob upload begin", member, channel.Payload{Kind: channel.KindBlobUploadBegin, Size: 10}},
		{"blob chunk", member, channel.Payload{Kind: channel.KindBlobChunk, BlobID: key, Data: key}},
		{"blob resume", member, channel.Payload{Kind: channel.KindBlobResume, BlobID: key}},
		{"blob commit", member, channel.Payload{Kind: channel.KindBlobCommit, BlobID: key, CiphertextHash: key}},
		{"blob fetch", member, channel.Payload{Kind: channel.KindBlobFetch, BlobID: key, ReadCapability: key}},
	} {
		t.Run(tc.p.Kind, func(t *testing.T) {
			logged.Reset()
			reply := r.srv.dispatchSession(context.Background(), tc.as, channel.Frame{ID: 9, Payload: tc.p}, time.Now())
			if reply.ID != 9 || reply.Payload.Code != channel.CodeInternal || reply.Payload.Message != "store error" {
				t.Fatalf("unexpected reply: %+v", reply)
			}
			if want := tc.operation + ": store error (sqlite_code=0)\n"; logged.String() != want {
				t.Fatalf("logged %q, want %q", logged.String(), want)
			}
		})
	}

	// A 403 here would tell a notice service that its key was revoked.
	logged.Reset()
	sub, refusal := r.srv.startWatch(context.Background(), member, channel.Frame{ID: 9})
	if sub != nil || refusal == nil || refusal.Payload.Code != channel.CodeInternal {
		t.Fatalf("subscription answered %+v", refusal)
	}
	if want := "activity subscription: store error (sqlite_code=0)\n"; logged.String() != want {
		t.Fatalf("logged %q, want %q", logged.String(), want)
	}

	logged.Reset()
	if _, err := r.srv.authorize(context.Background(), transport, time.Now()); err == nil {
		t.Fatal("a handshake was accepted without the database")
	}
	if want := "handshake: store error (sqlite_code=0)\n"; logged.String() != want {
		t.Fatalf("logged %q, want %q", logged.String(), want)
	}
}

func TestARejectedCapabilityIsStillForbidden(t *testing.T) {
	r := newWatchRig(t)
	r.srv.Logger = log.New(io.Discard, "", 0)
	if _, err := r.db.RevokeCredentials(context.Background(), r.id, [][]byte{r.cred}); err != nil {
		t.Fatal(err)
	}
	member := &session{device: &store.Device{IdentityID: r.id, DeviceID: r.device, Status: "active"}}
	for _, p := range []channel.Payload{
		{Kind: channel.KindEnvelopePut, MailboxID: r.mailbox.MailboxID, WriteCapability: r.mailbox.WriteCapability, DeliveryID: []byte("d")},
		{Kind: channel.KindEnvelopeFetch, MailboxID: r.mailbox.MailboxID, ReadCapability: r.mailbox.ReadCapability},
		{Kind: channel.KindEnvelopeAck, MailboxID: r.mailbox.MailboxID, ReadCapability: r.mailbox.ReadCapability},
	} {
		if reply := r.srv.dispatchSession(context.Background(), member, channel.Frame{Payload: p}, time.Now()); reply.Payload.Code != channel.CodeForbidden {
			t.Errorf("%s with a revoked capability: %+v", p.Kind, reply.Payload)
		}
	}
}

func TestMetricsReportTheDiskAndOmitWhatTheyCannotRead(t *testing.T) {
	r := newWatchRig(t)
	dir := t.TempDir()
	blobs, err := r.db.Blobs(dir)
	if err != nil {
		t.Fatal(err)
	}
	r.srv.Blobs = blobs
	if err := os.WriteFile(filepath.Join(dir, "staging", "00"), make([]byte, 300), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, store.DatabaseFile), make([]byte, 40), 0o600); err != nil {
		t.Fatal(err)
	}
	read := func() string {
		w := httptest.NewRecorder()
		r.srv.AdminHandler().ServeHTTP(w, httptest.NewRequest(http.MethodGet, MetricsPath, nil))
		return w.Body.String()
	}
	out := read()
	for name, value := range map[string]int{"arveil_blob_bytes": 300, "arveil_database_bytes": 40, "arveil_database_wal_bytes": 0} {
		if !strings.Contains(out, fmt.Sprintf("\n%s %d\n", name, value)) {
			t.Errorf("%s is not %d in:\n%s", name, value, out)
		}
	}
	if !strings.Contains(out, "\narveil_free_bytes ") {
		t.Errorf("no free space in:\n%s", out)
	}
	if err := os.RemoveAll(dir); err != nil {
		t.Fatal(err)
	}
	if out := read(); strings.Contains(out, "arveil_blob_bytes") || strings.Contains(out, "arveil_database_bytes") {
		t.Errorf("a size nobody could read is reported:\n%s", out)
	}
}
