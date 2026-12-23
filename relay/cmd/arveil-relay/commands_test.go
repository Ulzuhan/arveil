package main

import (
	"archive/tar"
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"database/sql"
	"encoding/hex"
	"io/fs"
	"log"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/Ulzuhan/arveil/relay/internal/metrics"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

// The commands run as an operator runs them: this test binary re-executes
// itself as the relay.
func TestMain(m *testing.M) {
	if os.Getenv("ARVEIL_RELAY_TEST_MAIN") != "" {
		main()
		return
	}
	os.Exit(m.Run())
}

func relayCommand(args ...string) *exec.Cmd {
	cmd := exec.Command(os.Args[0], args...)
	cmd.Env = append(os.Environ(), "ARVEIL_RELAY_TEST_MAIN=1")
	return cmd
}

// relay runs a command to its end and returns its exit code and output.
func relay(t *testing.T, args ...string) (int, string) {
	t.Helper()
	cmd := relayCommand(args...)
	var out bytes.Buffer
	cmd.Stdout, cmd.Stderr = &out, &out
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	stuck := time.AfterFunc(20*time.Second, func() { cmd.Process.Kill() })
	cmd.Wait()
	if !stuck.Stop() {
		t.Fatalf("%v did not end:\n%s", args, out.String())
	}
	return cmd.ProcessState.ExitCode(), out.String()
}

// serveOnce starts the relay on dir until it is ready, then stops it, and
// returns what it logged.
func serveOnce(t *testing.T, dir string) string {
	t.Helper()
	cmd := relayCommand("-data-dir", dir, "-listen", "127.0.0.1:0")
	var logged bytes.Buffer
	cmd.Stderr = &logged
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	line, _ := bufio.NewReader(stdout).ReadString('\n')
	cmd.Process.Kill()
	cmd.Wait()
	if !strings.HasPrefix(line, "bootstrap: ") {
		t.Fatalf("the relay did not start:\n%s", logged.String())
	}
	return logged.String()
}

func files(t *testing.T, dir string) []string {
	t.Helper()
	var out []string
	err := filepath.WalkDir(dir, func(path string, d fs.DirEntry, err error) error {
		if err == nil && path != dir {
			rel, _ := filepath.Rel(dir, path)
			out = append(out, rel)
		}
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func execSQL(t *testing.T, path, statement string) {
	t.Helper()
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Exec(statement); err != nil {
		t.Fatal(err)
	}
}

func recorded(t *testing.T, path string) int {
	t.Helper()
	version, err := store.RecordedSchema(path)
	if err != nil {
		t.Fatal(err)
	}
	return version
}

// schema5Realm is a realm as the relay of v0.2.0 left it: one numbering for
// every queue, and no watch keys.
func schema5Realm(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	serveOnce(t, dir)
	execSQL(t, filepath.Join(dir, "realm.db"), `
		DROP TABLE queued_envelopes;
		ALTER TABLE mailboxes DROP COLUMN next_seq;
		CREATE TABLE envelopes (
		    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
		    mailbox_id  BLOB NOT NULL REFERENCES mailboxes(mailbox_id),
		    delivery_id BLOB NOT NULL,
		    body_hash   BLOB NOT NULL,
		    hpke_enc    BLOB NOT NULL,
		    ciphertext  BLOB NOT NULL,
		    expires_at  INTEGER NOT NULL,
		    UNIQUE (mailbox_id, delivery_id)
		);
		DELETE FROM schema_migrations;
		INSERT INTO schema_migrations VALUES (5, 0);`)
	return dir
}

func TestBackupLeavesAnOlderSchemaAsItIs(t *testing.T) {
	dir := schema5Realm(t)
	out := filepath.Join(t.TempDir(), "backup.tar.gz")
	if code, said := relay(t, "backup", "-data-dir", dir, "-out", out); code != 0 {
		t.Fatalf("backup: %d\n%s", code, said)
	}
	if v := recorded(t, filepath.Join(dir, "realm.db")); v != 5 {
		t.Fatalf("backup migrated the realm to %d", v)
	}
	restored := filepath.Join(t.TempDir(), "restored")
	if code, said := relay(t, "restore", "-in", out, "-data-dir", restored); code != 0 {
		t.Fatalf("restore: %d\n%s", code, said)
	}
	if v := recorded(t, filepath.Join(restored, "realm.db")); v != 5 {
		t.Fatalf("the copy is at schema %d", v)
	}
}

func TestUnexpectedArgumentsStopBeforeTouchingTheDirectory(t *testing.T) {
	dir := t.TempDir()
	data := filepath.Join(dir, "data")
	for _, args := range [][]string{
		{"bakcup"},
		{"-data-dir", data, "backup"},
		{"-data-dir", data, "backup", "-out", filepath.Join(dir, "out.tar.gz")},
		{"backup", "-data-dir", data, "-out", filepath.Join(dir, "out.tar.gz"), "extra"},
		{"invite", "-data-dir", data, "extra"},
		{"make-owner", "-data-dir", data, "-identity", strings.Repeat("00", 32), "extra"},
		{"restore", "-in", filepath.Join(dir, "in"), "-data-dir", data, "extra"},
		{"healthcheck", "extra"},
	} {
		cmd := relayCommand(args...)
		cmd.Dir = dir // The default data directory is relative to it.
		out, _ := cmd.CombinedOutput()
		if code := cmd.ProcessState.ExitCode(); code != 2 || !strings.Contains(string(out), "unexpected argument") {
			t.Errorf("%v: exit %d\n%s", args, code, out)
		}
	}
	if left := files(t, dir); len(left) != 0 {
		t.Fatalf("created %v", left)
	}
}

func TestCommandsRefuseADirectoryThatIsNotARealm(t *testing.T) {
	dir := t.TempDir()
	out := filepath.Join(t.TempDir(), "backup.tar.gz")
	for _, args := range [][]string{
		{"backup", "-data-dir", dir, "-out", out},
		{"invite", "-data-dir", dir},
		{"make-owner", "-data-dir", dir, "-identity", strings.Repeat("00", 32)},
	} {
		code, said := relay(t, args...)
		if code != 1 || !strings.Contains(said, "no realm at "+dir) || !strings.Contains(said, "-data-dir") {
			t.Errorf("%v: exit %d\n%s", args, code, said)
		}
	}
	if left := files(t, dir); len(left) != 0 {
		t.Fatalf("created %v", left)
	}
	if _, err := os.Stat(out); err == nil {
		t.Fatal("backup of nothing left an archive")
	}
}

func TestBackupNeedsBothRealmKeys(t *testing.T) {
	for _, key := range []string{"realm-signing.key", "realm-noise.key"} {
		t.Run(key, func(t *testing.T) {
			dir, out := t.TempDir(), filepath.Join(t.TempDir(), "backup.tar.gz")
			serveOnce(t, dir)
			path := filepath.Join(dir, "server-secrets", key)
			if err := os.Truncate(path, 31); err != nil {
				t.Fatal(err)
			}
			if code, said := relay(t, "backup", "-data-dir", dir, "-out", out); code != 1 || !strings.Contains(said, "cannot be restored") {
				t.Fatalf("truncated key: exit %d\n%s", code, said)
			}
			os.Remove(out)
			os.Remove(path)
			if code, said := relay(t, "backup", "-data-dir", dir, "-out", out); code != 1 || !strings.Contains(said, key) {
				t.Fatalf("missing key: exit %d\n%s", code, said)
			}
			if _, err := os.Stat(out); err == nil {
				t.Fatal("left an archive without a key")
			}
		})
	}
}

func TestCommandsThatWriteNameBothSchemas(t *testing.T) {
	dir := schema5Realm(t)
	for _, args := range [][]string{
		{"invite", "-data-dir", dir},
		{"make-owner", "-data-dir", dir, "-identity", strings.Repeat("00", 32)},
	} {
		code, said := relay(t, args...)
		if code != 1 || !strings.Contains(said, "schema 5") || !strings.Contains(said, "needs 7") {
			t.Errorf("%v: exit %d\n%s", args, code, said)
		}
	}
	if v := recorded(t, filepath.Join(dir, "realm.db")); v != 5 {
		t.Fatalf("migrated to %d", v)
	}
}

func TestServingKeepsTheDatabaseItMigrates(t *testing.T) {
	dir := schema5Realm(t)
	path, kept := filepath.Join(dir, "realm.db"), filepath.Join(dir, "realm.db.pre-v7")
	// What an interrupted attempt leaves must not pass for a copy.
	if err := os.WriteFile(kept+".tmp", []byte("half a copy"), 0o600); err != nil {
		t.Fatal(err)
	}
	if logged := serveOnce(t, dir); !strings.Contains(logged, kept) {
		t.Fatalf("the log does not name the copy:\n%s", logged)
	}
	if a, b := recorded(t, path), recorded(t, kept); a != 7 || b != 5 {
		t.Fatalf("schema %d, copy %d", a, b)
	}
	if info, err := os.Stat(kept); err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("copy: %v %v", info, err)
	}
	if _, err := os.Stat(kept + ".tmp"); err == nil {
		t.Fatal("left the temporary copy")
	}
	// An earlier copy is the good one: it is never replaced.
	before, _ := os.ReadFile(kept)
	execSQL(t, path, `DELETE FROM schema_migrations WHERE version > 5; INSERT OR IGNORE INTO schema_migrations VALUES (6, 0);`)
	serveOnce(t, dir)
	if after, _ := os.ReadFile(kept); !bytes.Equal(before, after) {
		t.Fatal("replaced the first copy")
	}
}

// contents reads every file under dir except the ones SQLite keeps while a
// database is open.
func contents(t *testing.T, dir string) map[string]string {
	t.Helper()
	out := map[string]string{}
	for _, name := range files(t, dir) {
		b, err := os.ReadFile(filepath.Join(dir, name))
		if err == nil && !strings.HasSuffix(name, "-shm") && !strings.HasSuffix(name, "-wal") {
			out[name] = string(b)
		}
	}
	return out
}

func TestTheRelayNeverReplacesAKeyOfAUsedRealm(t *testing.T) {
	const member = `INSERT INTO realm_memberships VALUES (x'01', x'01', 'member', 'active', 0)`
	for name, lose := range map[string][]string{
		"signing key":  {"server-secrets/realm-signing.key"},
		"noise key":    {"server-secrets/realm-noise.key"},
		"every secret": {"server-secrets"},
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			serveOnce(t, dir)
			execSQL(t, filepath.Join(dir, "realm.db"), member)
			for _, path := range lose {
				if err := os.RemoveAll(filepath.Join(dir, path)); err != nil {
					t.Fatal(err)
				}
			}
			before := contents(t, dir)
			code, said := relay(t, "-data-dir", dir, "-listen", "127.0.0.1:0")
			if code != 1 || !strings.Contains(said, "realm key missing: server-secrets/realm-") ||
				!strings.Contains(said, "Restore the file from a backup") {
				t.Fatalf("exit %d\n%s", code, said)
			}
			code, said = relay(t, "invite", "-data-dir", dir)
			if code != 1 || strings.Contains(said, "invite: \n") || !strings.Contains(said, "realm key missing") {
				t.Fatalf("invite: exit %d\n%s", code, said)
			}
			if after := contents(t, dir); !maps.Equal(before, after) {
				t.Fatalf("the directory changed: %v, %v", slices.Sorted(maps.Keys(before)), slices.Sorted(maps.Keys(after)))
			}
			db, err := sql.Open("sqlite", filepath.Join(dir, "realm.db"))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			var invites int
			if err := db.QueryRow(`SELECT COUNT(*) FROM invites`).Scan(&invites); err != nil || invites != 0 {
				t.Fatalf("%d invitations left: %v", invites, err)
			}
		})
	}
}

func TestAnUnusedRealmStillGetsItsKeys(t *testing.T) {
	// The database exists, but nobody joined and no relay served it.
	dir := t.TempDir()
	st, err := store.Open(filepath.Join(dir, "realm.db"))
	if err != nil {
		t.Fatal(err)
	}
	st.Close()
	serveOnce(t, dir)
}

func TestRestoreRefusesAnArchiveWithoutItsKeys(t *testing.T) {
	dir, out := t.TempDir(), filepath.Join(t.TempDir(), "backup.tar")
	serveOnce(t, dir)
	for _, missing := range []string{"server-secrets/realm-signing.key", "server-secrets/realm-noise.key", "realm.db"} {
		f, err := os.Create(out)
		if err != nil {
			t.Fatal(err)
		}
		gz := gzip.NewWriter(f)
		tw := tar.NewWriter(gz)
		for _, name := range []string{"realm.db", "server-secrets/realm-signing.key", "server-secrets/realm-noise.key"} {
			if name != missing {
				if err := addFile(tw, filepath.Join(dir, name), name); err != nil {
					t.Fatal(err)
				}
			}
		}
		tw.Close()
		gz.Close()
		f.Close()
		target := filepath.Join(t.TempDir(), "restored")
		if code, said := relay(t, "restore", "-in", out, "-data-dir", target); code != 1 || !strings.Contains(said, missing) {
			t.Errorf("without %s: exit %d\n%s", missing, code, said)
		}
		if _, err := os.Stat(target); err == nil {
			t.Errorf("without %s: restored something", missing)
		}
	}
}

func TestAFirstStartMakesNoCopy(t *testing.T) {
	dir := t.TempDir()
	serveOnce(t, dir)
	serveOnce(t, dir)
	for _, name := range files(t, dir) {
		if strings.Contains(name, "pre-v") {
			t.Fatalf("made %s without a migration", name)
		}
	}
}

func TestASweepThatFailsDoesNotStopTheOthers(t *testing.T) {
	dir := t.TempDir()
	ctx := context.Background()
	st, err := store.Open(filepath.Join(dir, store.DatabaseFile))
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	blobs, err := st.Blobs(dir)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	identity, device := []byte{1}, []byte{3}
	if err := st.CreateInvite(ctx, []byte("t"), "member", now.Add(time.Hour), 1); err != nil {
		t.Fatal(err)
	}
	if err := st.RedeemInvite(ctx, []byte("t"), now, store.Enrollment{IdentityID: identity, RootPublic: identity,
		CredentialHash: []byte{2}, DeviceID: device, TransportKey: []byte{4}, SignedCred: []byte{5},
		NotAfter: now.Add(time.Hour).Unix(), ManifestSeq: 1, SignedManifest: []byte{6}}, nil); err != nil {
		t.Fatal(err)
	}
	mailbox, err := st.CreateMailbox(ctx, identity, device, now)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := st.PutEnvelope(ctx, mailbox.MailboxID, []byte("d"), []byte("e"), []byte("c"), 0, now); err != nil {
		t.Fatal(err)
	}
	if _, _, _, err := st.BeginPair(ctx, now, time.Minute); err != nil {
		t.Fatal(err)
	}
	blob, _, err := blobs.Begin(ctx, identity, 10, now)
	if err != nil {
		t.Fatal(err)
	}
	// A directory that is not empty stands where the upload should be: it
	// cannot be removed, whoever runs the test.
	upload := filepath.Join(dir, "staging", hex.EncodeToString(blob))
	if err := os.Remove(upload); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(upload, "x"), 0o700); err != nil {
		t.Fatal(err)
	}

	var logged bytes.Buffer
	metrics.LastSweep.Store(0)
	later := now.Add(60 * 24 * time.Hour)
	sweepOnce(ctx, st, blobs, log.New(&logged, "", 0), later)
	want := "blob sweep: store error (sqlite_code=0 file=other)\n" +
		"sweep: 1 envelope(s), 1 invite(s), 0 blob(s), 1 pairing(s) removed\n"
	if logged.String() != want {
		t.Fatalf("logged %q, want %q", logged.String(), want)
	}
	if metrics.LastSweep.Load() != 0 {
		t.Fatal("a failed sweep counts as done")
	}
	if err := os.RemoveAll(upload); err != nil {
		t.Fatal(err)
	}
	sweepOnce(ctx, st, blobs, log.New(&logged, "", 0), later)
	if metrics.LastSweep.Load() != later.Unix() {
		t.Fatal("a complete sweep is not recorded")
	}
}
