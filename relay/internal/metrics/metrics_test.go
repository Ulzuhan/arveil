package metrics

import (
	"strings"
	"testing"
)

func TestOutputIsLoadOnly(t *testing.T) {
	ConnectionsTotal.Store(7)
	EnvelopesStored.Store(3)
	var b strings.Builder
	StoreErrors.Store(4)
	LastSweep.Store(1_800_000_000)
	database, free := int64(8192), int64(1<<30)
	if err := WriteTo(&b, Snapshot{ActiveConnections: 2, DatabaseBytes: &database, FreeBytes: &free}); err != nil {
		t.Fatal(err)
	}
	out := b.String()
	for _, want := range []string{
		"arveil_connections_total 7",
		"arveil_connections_active 2",
		"arveil_envelopes_stored_total 3",
		"# TYPE arveil_uptime_seconds counter",
		"arveil_store_errors_total 4",
		"arveil_last_sweep_timestamp_seconds 1800000000",
		"arveil_database_bytes 8192",
		"arveil_free_bytes 1073741824",
	} {
		if !strings.Contains(out, want) {
			t.Errorf("missing %q in:\n%s", want, out)
		}
	}
	if strings.Contains(out, "arveil_blob_bytes") {
		t.Errorf("a size that was not read is reported:\n%s", out)
	}
	// No labels at all: a label is where a per-identity or per-mailbox
	// dimension would arrive, and there is no reason to have one here.
	// Help text may say "mailbox"; a sample may not carry one.
	for _, line := range strings.Split(out, "\n") {
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		if strings.ContainsAny(line, "{}") {
			t.Errorf("a sample carries labels: %q", line)
		}
		if fields := strings.Fields(line); len(fields) != 2 {
			t.Errorf("a sample is not `name value`: %q", line)
		}
	}
}
