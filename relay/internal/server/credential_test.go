package server

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"testing"
	"time"

	"github.com/Ulzuhan/arveil/relay/internal/channel"
	"github.com/Ulzuhan/arveil/relay/internal/identity"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

func TestACredentialOfTheWrongShapeIsAnsweredAndNotStored(t *testing.T) {
	r := newWatchRig(t)
	ctx := context.Background()
	public, root, err := ed25519.GenerateKey(nil)
	if err != nil {
		t.Fatal(err)
	}
	// Enroll that root with a device of its own.
	static, err := channel.GenerateStaticKeypair()
	if err != nil {
		t.Fatal(err)
	}
	id, device := identity.IdentityID(public), bytes.Repeat([]byte{8}, 16)
	first := signed(t, root, identity.CredentialContext, testCredential(root, device, static.Public))
	odd := signed(t, root, identity.CredentialContext, testCredential(root, []byte{1}, r.id))
	manifest := func(sequence uint64, hashes ...[]byte) []byte {
		return signed(t, root, identity.ManifestContext, identity.DeviceManifest{Version: identity.ManifestVersion,
			IdentityID: id, ManifestSequence: sequence, ActiveCredentialHashes: hashes})
	}
	now := time.Now()
	if err := r.db.CreateInvite(ctx, []byte("t2"), "member", now.Add(time.Hour), 1); err != nil {
		t.Fatal(err)
	}
	if err := r.db.RedeemInvite(ctx, []byte("t2"), now, store.Enrollment{IdentityID: id, RootPublic: public,
		CredentialHash: identity.CredentialHash(first), DeviceID: device, TransportKey: static.Public, SignedCred: first,
		NotAfter: now.Add(time.Hour).Unix(), ManifestSeq: 1, SignedManifest: manifest(1, identity.CredentialHash(first))}, nil); err != nil {
		t.Fatal(err)
	}
	member := r.dial(static)
	if f, _ := member.call(channel.Payload{Kind: channel.KindManifestPut,
		Manifest: manifest(2, identity.CredentialHash(first), identity.CredentialHash(odd))}); f.Payload.Kind != channel.KindAck {
		t.Fatalf("manifest refused: %+v", f.Payload)
	}
	if f, _ := member.call(channel.Payload{Kind: channel.KindCredentialPut, Credential: odd}); f.Payload.Code != channel.CodeUnauthorized {
		t.Fatalf("credential answered %+v", f.Payload)
	}
	if stored, err := r.db.CredentialByHash(ctx, id, identity.CredentialHash(odd)); err != nil || stored != nil {
		t.Fatalf("credential stored: %v", err)
	}
	if f, _ := member.call(channel.Payload{Kind: channel.KindPing}); f.Payload.Kind != channel.KindPong {
		t.Fatalf("the session ended: %+v", f.Payload)
	}
}
