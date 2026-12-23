package server

import (
	"context"
	"encoding/hex"
	"errors"
	"sync"
	"time"

	"github.com/Ulzuhan/arveil/relay/internal/channel"
	"github.com/Ulzuhan/arveil/relay/internal/metrics"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

// Activity notices (ADR-014). A session sends MailboxWatch to be told,
// with an empty MailboxWakeup, when a mailbox of its device holds mail the
// device has not been given yet. A device has at most one subscription per
// kind of session, so that the open app and its background service both
// hear. A new one replaces the previous of its kind, and a watch session
// whose subscription is replaced closes.
//
// Nothing here is durable. A subscription that starts on a mailbox holding
// mail is notified at once, so a notice lost while the device was away is
// recovered by reconnecting.

// DefaultWatchIdle is how long a subscribed session may stay silent before
// the relay closes it. Clients ping well within it; tunnels and NATs often
// close idle connections sooner, which is the client's to measure.
const DefaultWatchIdle = 10 * time.Minute

type subscription struct {
	identity []byte
	device   []byte
	// watchKey is the key a watch session authenticated with; nil for a
	// member session that subscribed.
	watchKey []byte
	wake     chan struct{} // capacity 1: notices coalesce
	done     chan struct{}
	once     sync.Once
}

// slot names the place this subscription takes in the hub.
func (s *subscription) slot() slotKey {
	return slotKey{deviceKey(s.identity, s.device), s.watchKey != nil}
}

func (s *subscription) cancel() { s.once.Do(func() { close(s.done) }) }

func (s *subscription) active() bool {
	select {
	case <-s.done:
		return false
	default:
		return true
	}
}

// deviceKey names a device by identity and device id together: a device id
// alone is chosen by the device, and the hub must not let one identity's
// subscription stand for another's.
func deviceKey(identity, device []byte) string {
	return hex.EncodeToString(identity) + "/" + hex.EncodeToString(device)
}

// slotKey is one device and one kind of session.
type slotKey struct {
	device string
	watch  bool
}

type watchHub struct {
	mu   sync.Mutex
	subs map[slotKey]*subscription
}

func (h *watchHub) subscribe(identity, device, watchKey []byte) *subscription {
	sub := &subscription{identity: identity, device: device, watchKey: watchKey,
		wake: make(chan struct{}, 1), done: make(chan struct{})}
	key := sub.slot()
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.subs == nil {
		h.subs = map[slotKey]*subscription{}
	}
	if old := h.subs[key]; old != nil {
		old.cancel()
	}
	h.subs[key] = sub
	metrics.WatchSubscriptions.Store(int64(len(h.subs)))
	return sub
}

// unsubscribe removes sub if nothing has replaced it.
func (h *watchHub) unsubscribe(sub *subscription) {
	sub.cancel()
	key := sub.slot()
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.subs[key] == sub {
		delete(h.subs, key)
	}
	metrics.WatchSubscriptions.Store(int64(len(h.subs)))
}

// wake tells both kinds of session of a device.
func (h *watchHub) wake(identity, device []byte) {
	key := deviceKey(identity, device)
	h.mu.Lock()
	defer h.mu.Unlock()
	for _, watch := range []bool{false, true} {
		if sub := h.subs[slotKey{key, watch}]; sub != nil {
			select {
			case sub.wake <- struct{}{}:
			default:
			}
		}
	}
}

// of lists the subscriptions of one identity's devices.
func (h *watchHub) of(identity []byte) []*subscription {
	h.mu.Lock()
	defer h.mu.Unlock()
	var out []*subscription
	for _, sub := range h.subs {
		if string(sub.identity) == string(identity) {
			out = append(out, sub)
		}
	}
	return out
}

// dropStaleWatch ends the subscription of the device's watch session if it
// holds a key other than `current` (nil: the key was removed).
func (h *watchHub) dropStaleWatch(identity, device, current []byte) {
	key := slotKey{deviceKey(identity, device), true}
	h.mu.Lock()
	sub := h.subs[key]
	if sub == nil || string(sub.watchKey) == string(current) {
		h.mu.Unlock()
		return
	}
	delete(h.subs, key)
	metrics.WatchSubscriptions.Store(int64(len(h.subs)))
	h.mu.Unlock()
	sub.cancel()
}

func (srv *Server) hub() *watchHub {
	srv.watchOnce.Do(func() { srv.watchers = &watchHub{} })
	return srv.watchers
}

func (srv *Server) watchIdle() time.Duration {
	if srv.WatchIdle > 0 {
		return srv.WatchIdle
	}
	return DefaultWatchIdle
}

// wakeMailbox notifies the sessions of the device owning a mailbox that holds
// mail it has not been given.
func (srv *Server) wakeMailbox(ctx context.Context, mailboxID []byte) {
	identity, device, err := srv.Store.MailboxOwner(ctx, mailboxID)
	if err != nil {
		srv.noteStoreError("activity notice", err)
		return
	}
	if device == nil {
		return
	}
	srv.hub().wake(identity, device)
}

// recheckWatchers closes the subscriptions of an identity's devices that no
// longer have an active credential, after a manifest or a recovery revoked
// some of them.
func (srv *Server) recheckWatchers(ctx context.Context, identity []byte, now time.Time) {
	for _, sub := range srv.hub().of(identity) {
		active, err := srv.Store.DeviceActive(ctx, sub.identity, sub.device, now)
		if err != nil {
			srv.noteStoreError("activity recheck", err)
			continue
		}
		if !active {
			srv.hub().unsubscribe(sub)
		}
	}
}

// stillEntitled re-reads, for the session's device, what the handshake
// established: an active, unexpired credential and, for a watch session,
// that its key is still the device's watch key. An error says nothing about
// either: the device must not be told that it lost them.
func (srv *Server) stillEntitled(ctx context.Context, s *session, now time.Time) (bool, error) {
	if s.watcher != nil {
		d, _, err := srv.Store.DeviceByWatchKey(ctx, s.remoteStatic, now)
		return err == nil && d != nil &&
			string(d.IdentityID) == string(s.watcher.IdentityID) && string(d.DeviceID) == string(s.watcher.DeviceID), err
	}
	if s.device == nil {
		return false, nil
	}
	return srv.Store.DeviceActive(ctx, s.device.IdentityID, s.device.DeviceID, now)
}

// watchDevice is the device a session may subscribe for.
func (s *session) watchDevice() *store.Device {
	if s.watcher != nil {
		return s.watcher
	}
	return s.device
}

// dispatchWatch is all a watch session may do. Every other frame is
// refused, including those a provisional session could send.
func (srv *Server) dispatchWatch(f channel.Frame) channel.Frame {
	switch f.Payload.Kind {
	case channel.KindPing:
		return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindPong}}
	case channel.KindEndpointListGet:
		return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindEndpointList, Signed: srv.SignedList}}
	default:
		return errFrame(f.ID, channel.CodeForbidden, "not allowed on a watch session")
	}
}

// watchKeySet registers, replaces or removes this device's watch key.
func (srv *Server) watchKeySet(ctx context.Context, s *session, f channel.Frame, now time.Time) channel.Frame {
	if !s.member() {
		return errFrame(f.ID, channel.CodeUnauthorized, "not a member session")
	}
	err := srv.Store.SetWatchKey(ctx, s.device.IdentityID, s.device.DeviceID, f.Payload.WatchKey, now)
	switch {
	case errors.Is(err, store.ErrWatchKeyShape):
		return errFrame(f.ID, channel.CodeBadRequest, "a watch key is 32 bytes")
	case errors.Is(err, store.ErrWatchKeyInUse):
		return errFrame(f.ID, channel.CodeConflict, "watch key already in use")
	case err != nil:
		return srv.storeError(f.ID, "watch key set", err)
	}
	// A removed or replaced key must not keep a session alive.
	srv.hub().dropStaleWatch(s.device.IdentityID, s.device.DeviceID, f.Payload.WatchKey)
	return channel.Frame{ID: f.ID, Payload: channel.Payload{Kind: channel.KindAck}}
}

// startWatch subscribes the session's device and returns the subscription,
// or an error frame. The caller answers Ack and then runs deliver. A key
// rotated or a device revoked since the handshake is refused here: until it
// subscribes, a session is not in the hub for revocation to find.
func (srv *Server) startWatch(ctx context.Context, s *session, f channel.Frame) (*subscription, *channel.Frame) {
	d := s.watchDevice()
	if d == nil {
		e := errFrame(f.ID, channel.CodeUnauthorized, "not a member or watch session")
		return nil, &e
	}
	entitled, err := srv.stillEntitled(ctx, s, time.Now())
	if err != nil {
		// Not a 403: a notice service takes that as a revoked key and stops.
		e := srv.storeError(f.ID, "activity subscription", err)
		return nil, &e
	}
	if !entitled {
		e := errFrame(f.ID, channel.CodeForbidden, "credential or watch key no longer valid")
		return nil, &e
	}
	var watchKey []byte
	if s.watcher != nil {
		watchKey = s.remoteStatic
	}
	return srv.hub().subscribe(d.IdentityID, d.DeviceID, watchKey), nil
}

// deliver writes one MailboxWakeup per notice until the subscription or
// the connection ends. It first checks for mail already waiting, and before
// each notice that the session is still entitled to it, which also ends a
// session whose credential expired.
func (srv *Server) deliver(ctx context.Context, s *session, sub *subscription, w *frameWriter) {
	has, err := srv.Store.DeviceHasMail(ctx, sub.identity, sub.device, time.Now())
	if err != nil && ctx.Err() == nil {
		srv.noteStoreError("activity notice", err)
	}
	if err == nil && has {
		select {
		case sub.wake <- struct{}{}:
		default:
		}
	}
	for {
		select {
		case <-ctx.Done():
			return
		case <-sub.done:
			if s.watcher != nil && ctx.Err() == nil {
				// A watch session exists only to be told; replaced or
				// revoked, it has nothing left to do.
				w.close("subscription ended")
			}
			return
		case <-sub.wake:
			entitled, err := srv.stillEntitled(ctx, s, time.Now())
			if ctx.Err() != nil {
				return
			}
			if err != nil {
				srv.noteStoreError("activity notice", err)
				if s.watcher == nil {
					continue // The session goes on; its next sync finds the mail.
				}
				// Closing makes the device return, and be told if there is mail.
				srv.hub().unsubscribe(sub)
				w.close("subscription ended")
				return
			}
			if !entitled {
				srv.hub().unsubscribe(sub)
				if s.watcher != nil && ctx.Err() == nil {
					w.close("credential or watch key no longer valid")
				}
				return
			}
			if err := w.writePadded(ctx, channel.Frame{Payload: channel.Payload{Kind: channel.KindMailboxWakeup}}); err != nil {
				return
			}
			metrics.WakeupsSent.Add(1)
		}
	}
}
