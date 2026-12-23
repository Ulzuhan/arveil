package server

import (
	"bytes"
	"context"
	"crypto/sha256"
	"errors"
	"time"

	"github.com/Ulzuhan/arveil/relay/internal/metrics"

	"github.com/Ulzuhan/arveil/relay/internal/channel"
	"github.com/Ulzuhan/arveil/relay/internal/identity"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

// session is the authorization state of one channel.
//
// A connection whose Noise static key is unknown is *provisional*: it may
// only redeem an invite, fetch the endpoint list and ping. Once the static
// key maps to an active credential the session is a *member* session.
type session struct {
	remoteStatic []byte
	device       *store.Device // nil while provisional
	// watcher is the device behind a watch key (ADR-014). A watch session
	// is never a member session: device stays nil and only dispatchWatch
	// answers it.
	watcher *store.Device
	// addr is what the per-address limits are keyed on. It never reaches
	// the database and never reaches a log line.
	addr               string
	invitationWindow   time.Time
	invitationRequests int
}

func (s *session) member() bool { return s.device != nil }

// authorize decides whether to answer message 1 at all: revoked or expired
// credentials are refused before message 2 (nothing is processed for them).
func (srv *Server) authorize(ctx context.Context, remoteStatic []byte, now time.Time) (*session, error) {
	if srv.Store == nil {
		return &session{remoteStatic: remoteStatic}, nil
	}
	d, err := srv.Store.DeviceByTransportKey(ctx, remoteStatic)
	if err != nil {
		srv.noteStoreError("handshake", err)
		return nil, err
	}
	if d != nil && (d.Status != "active" || d.NotAfter < now.Unix()) {
		return nil, errors.New("credential revoked or expired")
	}
	if d == nil {
		w, found, err := srv.Store.DeviceByWatchKey(ctx, remoteStatic, now)
		if err != nil {
			srv.noteStoreError("handshake", err)
			return nil, err
		}
		if found && w == nil {
			return nil, errors.New("watch key of a device without an active credential")
		}
		if w != nil {
			return &session{remoteStatic: remoteStatic, watcher: w}, nil
		}
	}
	return &session{remoteStatic: remoteStatic, device: d}, nil
}

func errFrame(id uint64, code uint16, msg string) channel.Frame {
	return channel.Frame{ID: id, Payload: channel.Payload{Kind: channel.KindError, Code: code, Message: msg}}
}

func (srv *Server) dispatchSession(ctx context.Context, s *session, f channel.Frame, now time.Time) channel.Frame {
	switch f.Payload.Kind {
	case channel.KindInvitePolicyGet, channel.KindInviteCreate, channel.KindInviteList, channel.KindInviteGet, channel.KindInviteRevoke, channel.KindInviteAccept, channel.KindKeyPackagesClaimOnce:
		return srv.invitation(ctx, s, f, now)
	case channel.KindPing:
		return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindPong}}
	case channel.KindEndpointListGet:
		return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindEndpointList, Signed: srv.SignedList}}
	case channel.KindInviteRedeem:
		return srv.inviteRedeem(ctx, s, f, now)
	case channel.KindCredentialPut:
		return srv.credentialPut(ctx, s, f, now)
	case channel.KindManifestPut:
		return srv.manifestPut(ctx, s, f)
	case channel.KindManifestGet:
		return srv.manifestGet(ctx, s, f)
	case channel.KindCredentialGet:
		return srv.credentialGet(ctx, s, f)
	case channel.KindRecoverIdentity:
		return srv.recoverIdentity(ctx, s, f, now)
	case channel.KindNotifyHintSet:
		return srv.notifyHintSet(ctx, s, f, now)
	case channel.KindWatchKeySet:
		return srv.watchKeySet(ctx, s, f, now)
	case channel.KindPairBegin:
		return srv.pairBegin(ctx, s, f, now)
	case channel.KindPairPut:
		return srv.pairPut(ctx, f, now)
	case channel.KindPairGet:
		return srv.pairGet(ctx, f, now)
	case channel.KindBlobUploadBegin:
		return srv.blobUploadBegin(ctx, s, f, now)
	case channel.KindBlobChunk:
		return srv.blobChunk(ctx, s, f)
	case channel.KindBlobCommit:
		return srv.blobCommit(ctx, s, f, now)
	case channel.KindBlobFetch:
		return srv.blobFetch(ctx, s, f, now)
	case channel.KindBlobResume:
		return srv.blobResume(ctx, s, f)
	case channel.KindKeyPackagesPublish:
		return srv.keyPackagesPublish(ctx, s, f, now)
	case channel.KindKeyPackagesStatus:
		return srv.keyPackagesStatus(ctx, s, f)
	case channel.KindKeyPackagesClaim:
		return srv.keyPackagesClaim(ctx, s, f)
	case channel.KindMailboxCreate:
		return srv.mailboxCreate(ctx, s, f, now)
	case channel.KindEnvelopePut:
		return srv.envelopePut(ctx, s, f, now)
	case channel.KindEnvelopeFetch:
		return srv.envelopeFetch(ctx, s, f, now)
	case channel.KindEnvelopeAck:
		return srv.envelopeAck(ctx, s, f, now)
	default:
		return errFrame(f.ID, channel.CodeBadRequest, "unsupported frame")
	}
}

func (srv *Server) inviteRedeem(ctx context.Context, s *session, f channel.Frame, now time.Time) channel.Frame {
	if srv.Store == nil {
		return errFrame(f.ID, channel.CodeInternal, "no store")
	}
	v, err := identity.VerifyCredential(f.Payload.Credential, uint64(now.Unix()))
	if err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "credential rejected")
	}
	// A session that is already a member may be retrying after an answer it
	// never received. That is only plausible for the credential this session
	// was authorised with; anything else is a different device asking.
	if s.member() && !bytes.Equal(s.device.CredentialHash, v.Hash) {
		return errFrame(f.ID, channel.CodeConflict, "session is already a member")
	}
	// The root authorized exactly this session's Noise key for transport.
	if err := v.BindsSession(s.remoteStatic); err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "credential does not bind this session")
	}
	m, err := identity.VerifyManifest(f.Payload.Manifest, v.Root)
	if err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "manifest rejected")
	}
	if m.ManifestSequence != 1 || !containsHash(m.ActiveCredentialHashes, v.Hash) || len(m.PreviousManifestHash) != 0 {
		return errFrame(f.ID, channel.CodeBadRequest, "first manifest must be sequence 1 and list the credential")
	}
	tokenHash := sha256.Sum256(f.Payload.Token)
	err = srv.Store.RedeemInvite(ctx, tokenHash[:], now, store.Enrollment{
		IdentityID:     v.IdentityID,
		RootPublic:     v.Root,
		CredentialHash: v.Hash,
		DeviceID:       v.Credential.DeviceID,
		TransportKey:   v.Credential.TransportNoisePublicKey,
		SignedCred:     f.Payload.Credential,
		NotAfter:       int64(v.Credential.Validity.NotAfter),
		ManifestSeq:    m.ManifestSequence,
		SignedManifest: f.Payload.Manifest,
	}, nil)
	switch {
	// The same token, identity and credential as before: the work was done,
	// and the answer is the one recorded then, not a conflict.
	case errors.Is(err, store.ErrAlreadyRedeemed):
		s.device = &store.Device{
			CredentialHash: v.Hash,
			IdentityID:     v.IdentityID,
			DeviceID:       v.Credential.DeviceID,
			Status:         "active",
			NotAfter:       int64(v.Credential.Validity.NotAfter),
		}
		return channel.Frame{
			ID:      f.ID,
			Payload: channel.Payload{Kind: channel.KindInviteRedeemed, IdentityID: v.IdentityID},
		}
	case errors.Is(err, store.ErrInviteInvalid):
		return errFrame(f.ID, channel.CodeGone, "invite invalid")
	case errors.Is(err, store.ErrAlreadyMember), errors.Is(err, store.ErrDeviceKeyInUse):
		return errFrame(f.ID, channel.CodeConflict, "already enrolled")
	case err != nil:
		return srv.storeError(f.ID, "invite redeem", err)
	}
	s.device = &store.Device{
		CredentialHash: v.Hash,
		IdentityID:     v.IdentityID,
		DeviceID:       v.Credential.DeviceID,
		Status:         "active",
		NotAfter:       int64(v.Credential.Validity.NotAfter),
	}
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindInviteRedeemed, IdentityID: v.IdentityID}}
}

func (srv *Server) credentialPut(ctx context.Context, s *session, f channel.Frame, now time.Time) channel.Frame {
	if !s.member() {
		return errFrame(f.ID, channel.CodeUnauthorized, "not a member session")
	}
	v, err := identity.VerifyCredential(f.Payload.Credential, uint64(now.Unix()))
	if err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "credential rejected")
	}
	root, err := srv.Store.RootPublic(ctx, s.device.IdentityID)
	if err != nil && !errors.Is(err, store.ErrUnknownIdentity) {
		return srv.storeError(f.ID, "credential put", err)
	}
	if err != nil || string(root) != string(v.Root) {
		return errFrame(f.ID, channel.CodeForbidden, "credential is not signed by this member's root")
	}
	// Enrollment is never silent: the newest manifest, signed by the root,
	// must already list this credential as active.
	seq, signed, err := srv.Store.LatestManifest(ctx, s.device.IdentityID)
	if err != nil {
		return srv.storeError(f.ID, "credential put", err)
	}
	if signed == nil {
		return errFrame(f.ID, channel.CodeBadRequest, "no manifest for this identity")
	}
	m, err := identity.VerifyManifest(signed, root)
	if err != nil || !containsHash(m.ActiveCredentialHashes, v.Hash) {
		return errFrame(f.ID, channel.CodeBadRequest, "credential not listed active in the newest manifest")
	}
	err = srv.Store.PutCredential(ctx, store.Enrollment{
		IdentityID:     v.IdentityID,
		CredentialHash: v.Hash,
		DeviceID:       v.Credential.DeviceID,
		TransportKey:   v.Credential.TransportNoisePublicKey,
		SignedCred:     f.Payload.Credential,
		NotAfter:       int64(v.Credential.Validity.NotAfter),
	})
	if errors.Is(err, store.ErrDeviceKeyInUse) {
		return errFrame(f.ID, channel.CodeConflict, "transport key already registered")
	}
	if err != nil {
		return srv.storeError(f.ID, "credential put", err)
	}
	srv.Logger.Printf("device linked: identity %x device %x under manifest %d", s.device.IdentityID[:4], v.Credential.DeviceID[:4], seq)
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindAck}}
}

func (srv *Server) manifestPut(ctx context.Context, s *session, f channel.Frame) channel.Frame {
	if !s.member() {
		return errFrame(f.ID, channel.CodeUnauthorized, "not a member session")
	}
	root, err := srv.Store.RootPublic(ctx, s.device.IdentityID)
	if errors.Is(err, store.ErrUnknownIdentity) {
		return errFrame(f.ID, channel.CodeForbidden, "unknown member")
	}
	if err != nil {
		return srv.storeError(f.ID, "manifest put", err)
	}
	m, err := identity.VerifyManifest(f.Payload.Manifest, root)
	if err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "manifest rejected")
	}
	revoked, err := srv.Store.PublishManifest(ctx, s.device.IdentityID, m.ManifestSequence, f.Payload.Manifest, m.RevokedCredentialHashes)
	if errors.Is(err, store.ErrManifestOrder) {
		return errFrame(f.ID, channel.CodeConflict, "manifest sequence not increasing")
	}
	if err != nil {
		return srv.storeError(f.ID, "manifest put", err)
	}
	srv.Logger.Printf("manifest %d for identity %x: %d active, %d revoked (%d newly revoked)", m.ManifestSequence, s.device.IdentityID[:4], len(m.ActiveCredentialHashes), len(m.RevokedCredentialHashes), revoked)
	if revoked > 0 {
		srv.recheckWatchers(ctx, s.device.IdentityID, time.Now())
	}
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindAck}}
}

// notifyHintSet stores or clears this device's notification endpoint.
func (srv *Server) notifyHintSet(ctx context.Context, s *session, f channel.Frame, now time.Time) channel.Frame {
	if !s.member() {
		return errFrame(f.ID, channel.CodeUnauthorized, "not a member session")
	}
	if f.Payload.URL != "" && !validHintURL(f.Payload.URL) {
		return errFrame(f.ID, channel.CodeBadRequest, "a hint endpoint must be an http or https URL without credentials")
	}
	if err := srv.Store.SetNotifyHint(ctx, s.device.DeviceID, f.Payload.URL, now); err != nil {
		return srv.storeError(f.ID, "notify hint set", err)
	}
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindAck}}
}

// Pairing rendezvous (M3.1). A provisional session may use these frames:
// the device being paired has no credential yet. The capability is the only
// authorization, and the realm never learns what the blobs mean.
func (srv *Server) pairBegin(ctx context.Context, s *session, f channel.Frame, now time.Time) channel.Frame {
	if srv.Store == nil {
		return errFrame(f.ID, channel.CodeInternal, "no store")
	}
	// The one surface a stranger can touch: bounded per address before the
	// global cap, so one address cannot take everyone else's pairings.
	if !srv.Limits.AllowPairing(s.addr, now) {
		metrics.PairingsRefused.Add(1)
		srv.Logger.Printf("pairing refused by a per-address limit")
		return errFrame(f.ID, channel.CodeQuota, "too many pairings from this address; wait and try again")
	}
	id, capability, expires, err := srv.Store.BeginPair(ctx, now, srv.PairTTL)
	if errors.Is(err, store.ErrPairBusy) {
		metrics.PairingsRefused.Add(1)
		return errFrame(f.ID, channel.CodeQuota, "too many pairings in progress")
	}
	if err != nil {
		return srv.storeError(f.ID, "pairing begin", err)
	}
	metrics.PairingsOpened.Add(1)
	return channel.Frame{ID: f.ID, Payload: channel.Payload{
		Kind: channel.KindPairStarted, PairID: id, Capability: capability, ExpiresAt: uint64(expires),
	}}
}

func (srv *Server) pairError(id uint64, err error) (channel.Frame, bool) {
	switch {
	case errors.Is(err, store.ErrPairUnknown):
		return errFrame(id, channel.CodeGone, "unknown rendezvous, wrong capability or expired"), true
	case errors.Is(err, store.ErrPairSlot):
		return errFrame(id, channel.CodeBadRequest, "unknown slot"), true
	case errors.Is(err, store.ErrPairSize):
		return errFrame(id, channel.CodeTooLarge, "payload too large for a rendezvous slot"), true
	case errors.Is(err, store.ErrPairTaken):
		return errFrame(id, channel.CodeConflict, "that slot already holds different bytes"), true
	case err != nil:
		return srv.storeError(id, "pairing access", err), true
	}
	return channel.Frame{}, false
}

func (srv *Server) pairPut(ctx context.Context, f channel.Frame, now time.Time) channel.Frame {
	if srv.Store == nil {
		return errFrame(f.ID, channel.CodeInternal, "no store")
	}
	err := srv.Store.PutPair(ctx, f.Payload.PairID, f.Payload.Capability, f.Payload.Slot, f.Payload.Data, now)
	if frame, bad := srv.pairError(f.ID, err); bad {
		return frame
	}
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindAck}}
}

func (srv *Server) pairGet(ctx context.Context, f channel.Frame, now time.Time) channel.Frame {
	if srv.Store == nil {
		return errFrame(f.ID, channel.CodeInternal, "no store")
	}
	data, err := srv.Store.GetPair(ctx, f.Payload.PairID, f.Payload.Capability, f.Payload.Slot, now)
	if frame, bad := srv.pairError(f.ID, err); bad {
		return frame
	}
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindPairFetched, Data: data}}
}

// recoverIdentity is the only way a provisional session becomes a member
// without an invite (ADR-006): possession of the identity's root is the
// authorization, and the realm only checks that the chain it already holds
// is advanced, never rolled back.
func (srv *Server) recoverIdentity(ctx context.Context, s *session, f channel.Frame, now time.Time) channel.Frame {
	if srv.Store == nil {
		return errFrame(f.ID, channel.CodeInternal, "no store")
	}
	v, err := identity.VerifyCredential(f.Payload.Credential, uint64(now.Unix()))
	if err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "credential rejected")
	}
	if err := v.BindsSession(s.remoteStatic); err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "credential does not bind this session")
	}
	root, err := srv.Store.RootPublic(ctx, v.IdentityID)
	if errors.Is(err, store.ErrUnknownIdentity) {
		return errFrame(f.ID, channel.CodeForbidden, "unknown identity")
	}
	if err != nil {
		return srv.storeError(f.ID, "identity recovery", err)
	}
	if string(root) != string(v.Root) {
		return errFrame(f.ID, channel.CodeForbidden, "credential is not signed by this identity's root")
	}
	m, err := identity.VerifyManifest(f.Payload.Manifest, root)
	if err != nil {
		return errFrame(f.ID, channel.CodeUnauthorized, "manifest rejected")
	}
	if !containsHash(m.ActiveCredentialHashes, v.Hash) {
		return errFrame(f.ID, channel.CodeBadRequest, "manifest does not list the new credential as active")
	}
	previous, err := srv.Store.RecoverIdentity(ctx, store.Enrollment{
		IdentityID:     v.IdentityID,
		CredentialHash: v.Hash,
		DeviceID:       v.Credential.DeviceID,
		TransportKey:   v.Credential.TransportNoisePublicKey,
		SignedCred:     f.Payload.Credential,
		NotAfter:       int64(v.Credential.Validity.NotAfter),
		ManifestSeq:    m.ManifestSequence,
		SignedManifest: f.Payload.Manifest,
	}, m.RevokedCredentialHashes, now)
	switch {
	case errors.Is(err, store.ErrRequestConflict):
		return errFrame(f.ID, channel.CodeConflict, "recovery request changed or credential is no longer active")
	case errors.Is(err, store.ErrManifestOrder):
		return errFrame(f.ID, channel.CodeConflict, "the realm holds a newer manifest for this identity")
	case errors.Is(err, store.ErrDeviceKeyInUse):
		return errFrame(f.ID, channel.CodeConflict, "transport key already registered")
	case err != nil:
		return srv.storeError(f.ID, "identity recovery", err)
	}
	s.device = &store.Device{
		CredentialHash: v.Hash,
		IdentityID:     v.IdentityID,
		DeviceID:       v.Credential.DeviceID,
		Status:         "active",
		NotAfter:       int64(v.Credential.Validity.NotAfter),
	}
	srv.Logger.Printf("identity recovered: %x now on device %x, manifest %d (was %d)", v.IdentityID[:4], v.Credential.DeviceID[:4], m.ManifestSequence, previous)
	srv.recheckWatchers(ctx, v.IdentityID, now)
	return channel.Frame{ID: f.ID, Payload: channel.Payload{
		Kind: channel.KindRecovered, IdentityID: v.IdentityID, PreviousSequence: previous,
	}}
}

// manifestGet returns the newest manifest the realm holds for an identity,
// so members can learn revocations even when the in-group copy is late. A
// realm that hides versions is caught by the in-group copy, and the reverse.
func (srv *Server) manifestGet(ctx context.Context, s *session, f channel.Frame) channel.Frame {
	if !s.member() {
		return errFrame(f.ID, channel.CodeUnauthorized, "not a member session")
	}
	_, signed, err := srv.Store.LatestManifest(ctx, f.Payload.IdentityID)
	if err != nil {
		return srv.storeError(f.ID, "manifest get", err)
	}
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindManifestLatest, Manifest: signed}}
}

// credentialGet returns the signed credential an identity registered under
// a hash, so a member can check that a route or a contact card names keys
// its root actually signed. The realm cannot forge one: the client verifies
// the signature under the root it already holds and compares the hash.
func (srv *Server) credentialGet(ctx context.Context, s *session, f channel.Frame) channel.Frame {
	if !s.member() {
		return errFrame(f.ID, channel.CodeUnauthorized, "not a member session")
	}
	signed, err := srv.Store.CredentialByHash(ctx, f.Payload.IdentityID, f.Payload.CredentialHash)
	if err != nil {
		return srv.storeError(f.ID, "credential get", err)
	}
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindCredentialFound, Credential: signed}}
}

func containsHash(list [][]byte, h []byte) bool {
	for _, x := range list {
		if string(x) == string(h) {
			return true
		}
	}
	return false
}
