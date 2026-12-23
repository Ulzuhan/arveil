package store

import (
	"path/filepath"
	"testing"
	"time"
)

// guideFloor is what docs/OPERATIONS.md tells an operator to run after
// restoring into a relay that does not raise the floor itself.
const guideFloor = `UPDATE mailboxes SET next_seq = MAX(next_seq, CAST(strftime('%s','now') AS INTEGER) << 20);`

func TestARestoredRealmDeliversNewMessagesToOldCursors(t *testing.T) {
	for name, raise := range map[string]func(*testing.T, *Store, time.Time){
		"at start": func(t *testing.T, s *Store, now time.Time) {
			if err := s.RaiseSeqFloor(t.Context(), now); err != nil {
				t.Fatal(err)
			}
		},
		"by hand": func(t *testing.T, s *Store, _ time.Time) {
			if _, err := s.db.Exec(guideFloor); err != nil {
				t.Fatal(err)
			}
		},
	} {
		t.Run(name, func(t *testing.T) {
			s, ctx, now := memberStore(t)
			now = time.Now().Add(-time.Hour) // The realm was in use an hour ago.
			mb, err := s.CreateMailbox(ctx, []byte{1, 1}, []byte{1, 2}, now)
			if err != nil {
				t.Fatal(err)
			}
			put := func(s *Store, id string) {
				t.Helper()
				if _, err := s.PutEnvelope(ctx, mb.MailboxID, []byte(id), []byte("e"), []byte(id), 0, now); err != nil {
					t.Fatal(err)
				}
			}
			if err := s.RaiseSeqFloor(ctx, now); err != nil {
				t.Fatal(err)
			}
			put(s, "before")
			backup := filepath.Join(t.TempDir(), DatabaseFile)
			if err := s.BackupTo(ctx, backup); err != nil {
				t.Fatal(err)
			}
			// The relay restarts and delivers more after the backup.
			if err := s.RaiseSeqFloor(ctx, now.Add(30*time.Minute)); err != nil {
				t.Fatal(err)
			}
			put(s, "after 1")
			put(s, "after 2")
			_, cursor, err := s.FetchEnvelopes(ctx, mb.MailboxID, 0, 0, now)
			if err != nil {
				t.Fatal(err)
			}

			restored, err := Open(backup)
			if err != nil {
				t.Fatal(err)
			}
			defer restored.Close()
			raise(t, restored, time.Now())
			put(restored, "new")
			items, _, err := restored.FetchEnvelopes(ctx, mb.MailboxID, cursor, 0, now)
			if err != nil || len(items) != 1 || string(items[0].DeliveryID) != "new" {
				t.Fatalf("the client reads %v, %v", items, err)
			}
		})
	}
}

func TestTheSequenceFloorNeverGoesBack(t *testing.T) {
	s, ctx, now := memberStore(t)
	mb, err := s.CreateMailbox(ctx, []byte{1, 1}, []byte{1, 2}, now)
	if err != nil {
		t.Fatal(err)
	}
	next := func() (n int64) {
		if err := s.db.QueryRow(`SELECT next_seq FROM mailboxes WHERE mailbox_id = ?`, mb.MailboxID).Scan(&n); err != nil {
			t.Fatal(err)
		}
		return n
	}
	if err := s.RaiseSeqFloor(ctx, now); err != nil {
		t.Fatal(err)
	}
	high := next()
	if high != now.Unix()<<20 {
		t.Fatalf("floor %d", high)
	}
	if err := s.RaiseSeqFloor(ctx, now.Add(-24*time.Hour)); err != nil {
		t.Fatal(err)
	}
	if next() != high {
		t.Fatalf("the counter went from %d to %d", high, next())
	}
}
