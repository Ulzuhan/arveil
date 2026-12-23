package server

import (
	"bytes"
	"context"
	"fmt"
	"testing"
	"time"

	"github.com/Ulzuhan/arveil/relay/internal/channel"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

func (r *watchRig) queue(count, size int) {
	r.t.Helper()
	for i := range count {
		if _, err := r.db.PutEnvelope(context.Background(), r.mailbox.MailboxID, fmt.Appendf(nil, "%032d", i),
			bytes.Repeat([]byte{1}, 32), make([]byte, size), 0, time.Now()); err != nil {
			r.t.Fatal(err)
		}
	}
}

// pages reads the mailbox as a client does and returns each page's length.
func (r *watchRig) pages(member *testConn, limit uint16) []int {
	r.t.Helper()
	var out []int
	var cursor uint64
	for {
		f, _ := member.call(channel.Payload{Kind: channel.KindEnvelopeFetch, MailboxID: r.mailbox.MailboxID,
			ReadCapability: r.mailbox.ReadCapability, Cursor: cursor, Limit: limit})
		if f.Payload.Kind != channel.KindEnvelopes {
			r.t.Fatalf("fetch after %v: %+v", out, f.Payload)
		}
		if len(f.Payload.Items) == 0 {
			return out
		}
		out = append(out, len(f.Payload.Items))
		cursor = f.Payload.NextCursor
	}
}

func TestAPageOfLongMessagesFitsInAFrame(t *testing.T) {
	for _, tc := range []struct {
		count, size int
		want        []int
	}{
		{16, 64 * 1024, []int{8, 8}},
		{60, 64 * 1024, []int{8, 8, 8, 8, 8, 8, 8, 4}},
		{4, store.MaxEnvelopeBytes, []int{2, 2}},
		{1, store.MaxEnvelopeBytes, []int{1}},
		{60, 300, []int{50, 10}},
	} {
		t.Run(fmt.Sprintf("%d of %d bytes", tc.count, tc.size), func(t *testing.T) {
			r := newWatchRig(t)
			r.queue(tc.count, tc.size)
			if got := r.pages(r.dial(r.static), 50); fmt.Sprint(got) != fmt.Sprint(tc.want) {
				t.Fatalf("pages of %v envelopes, want %v", got, tc.want)
			}
		})
	}
}

func TestAnAnswerThatDoesNotFitIsRefusedAndTheChannelLives(t *testing.T) {
	r := newWatchRig(t)
	r.srv.SignedList = make([]byte, channel.MaxFrameBytes+1)
	member := r.dial(r.static)
	if f, _ := member.call(channel.Payload{Kind: channel.KindEndpointListGet}); f.Payload.Code != channel.CodeTooLarge {
		t.Fatalf("answered %+v", f.Payload)
	}
	if f, _ := member.call(channel.Payload{Kind: channel.KindPing}); f.Payload.Kind != channel.KindPong {
		t.Fatalf("the channel did not survive: %+v", f.Payload)
	}
}
