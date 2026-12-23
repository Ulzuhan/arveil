package store

import (
	"strings"
	"testing"
)

func plan(t *testing.T, s *Store, query string, args ...any) string {
	t.Helper()
	rows, err := s.db.Query("EXPLAIN QUERY PLAN "+query, args...)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	var out []string
	for rows.Next() {
		var id, parent, unused int
		var detail string
		if err := rows.Scan(&id, &parent, &unused, &detail); err != nil {
			t.Fatal(err)
		}
		out = append(out, detail)
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	return strings.Join(out, "\n")
}

func TestQueueQueriesReadOnlyWhatTheyNeed(t *testing.T) {
	s, _, _ := memberStore(t)
	if got := plan(t, s, sweepQuery, 0); !strings.Contains(got, "queued_envelopes_by_expiry") || strings.Contains(got, "SCAN") {
		t.Errorf("the sweep reads every envelope:\n%s", got)
	}
	for name, got := range map[string]string{
		"device has mail": plan(t, s, deviceHasMailQuery, []byte{1}, []byte{2}, 0),
		"fetch":           plan(t, s, fetchQuery, []byte{1}, 0, 0, 100),
	} {
		if !strings.Contains(got, "(mailbox_id=?") || strings.Contains(got, "by_expiry") {
			t.Errorf("%s does not go through its mailbox:\n%s", name, got)
		}
	}
}
