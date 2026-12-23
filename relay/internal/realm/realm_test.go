package realm

import (
	"bytes"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestCreateMakesKeysOnceAndLoadMakesNone(t *testing.T) {
	dir := t.TempDir()
	if _, err := Load(dir); !errors.Is(err, ErrMissingKey) {
		t.Fatalf("load of an empty directory: %v", err)
	}
	if left, _ := os.ReadDir(dir); len(left) != 0 {
		t.Fatalf("load created %v", left)
	}
	first, err := Create(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, again := range []func(string) (*Identity, error){Load, Create} {
		id, err := again(dir)
		if err != nil || !bytes.Equal(id.ID, first.ID) || !bytes.Equal(id.NoiseKey.Public, first.NoiseKey.Public) {
			t.Fatalf("identity changed: %v", err)
		}
	}
}

func TestLoadNamesTheMissingKeyAndCreatesNothing(t *testing.T) {
	for _, name := range []string{signingKeyFile, noiseKeyFile} {
		dir := t.TempDir()
		if _, err := Create(dir); err != nil {
			t.Fatal(err)
		}
		path := filepath.Join(dir, secretsDir, name)
		os.Remove(path)
		if _, err := Load(dir); !errors.Is(err, ErrMissingKey) || !strings.Contains(err.Error(), name) {
			t.Fatalf("%s: %v", name, err)
		}
		if _, err := os.Stat(path); err == nil {
			t.Fatalf("load replaced %s", name)
		}
	}
}

func TestATruncatedKeyIsRefusedAndKept(t *testing.T) {
	dir := t.TempDir()
	if _, err := Create(dir); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, secretsDir, noiseKeyFile)
	if err := os.Truncate(path, 31); err != nil {
		t.Fatal(err)
	}
	for _, open := range []func(string) (*Identity, error){Load, Create} {
		if _, err := open(dir); err == nil || errors.Is(err, ErrMissingKey) {
			t.Fatalf("truncated key: %v", err)
		}
	}
	if b, _ := os.ReadFile(path); len(b) != 31 {
		t.Fatalf("the key was replaced: %d bytes", len(b))
	}
}

func TestServedOnlyAfterASequence(t *testing.T) {
	dir := t.TempDir()
	id, err := Create(dir)
	if err != nil {
		t.Fatal(err)
	}
	if served, err := Served(dir); err != nil || served {
		t.Fatalf("a new realm counts as served: %v", err)
	}
	if _, err := id.NextSequence(time.Now()); err != nil {
		t.Fatal(err)
	}
	if served, err := Served(dir); err != nil || !served {
		t.Fatalf("not served after a sequence: %v", err)
	}
}

func TestTheEndpointSequenceFollowsTheClockAndNeverGoesBack(t *testing.T) {
	id, err := Create(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	next := func(at int64) uint64 {
		t.Helper()
		seq, err := id.NextSequence(time.Unix(at, 0))
		if err != nil {
			t.Fatal(err)
		}
		return seq
	}
	path := filepath.Join(id.dir, sequenceFile)
	store := func(value string) {
		if err := os.WriteFile(path, []byte(value+"\n"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	store("41") // What an earlier relay counted.
	const now = 1_800_000_000
	if got := next(now); got != now {
		t.Fatalf("first start: %d", got)
	}
	if got := next(now); got != now+1 {
		t.Fatalf("second start in the same second: %d", got)
	}
	if got := next(now - 5000); got != now+2 {
		t.Fatalf("clock set back: %d", got)
	}
	store("41") // Restored from an old backup.
	if got := next(now + 60); got != now+60 {
		t.Fatalf("after a restore: %d", got)
	}
	if got := next(-5); got != now+61 {
		t.Fatalf("clock before 1970: %d", got)
	}
}
