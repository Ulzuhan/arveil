package main

import (
	"context"
	"errors"
	"fmt"
	"log"
	"os"
	"path/filepath"

	"github.com/Ulzuhan/arveil/relay/internal/store"
)

// copyBeforeMigration keeps the database as the previous relay left it, in
// realm.db.pre-v<new schema>, when opening it is about to migrate it. The copy
// is written under a temporary name: under its own name it is complete.
func copyBeforeMigration(dataDir string, logger *log.Logger) error {
	path := filepath.Join(dataDir, backupDB)
	kept := fmt.Sprintf("%s.pre-v%d", path, store.SchemaVersion)
	tmp := kept + ".tmp"
	if err := os.Remove(tmp); err != nil && !errors.Is(err, os.ErrNotExist) {
		return err
	}
	recorded, err := store.RecordedSchema(path)
	if errors.Is(err, store.ErrNoRealm) {
		return nil // First start: Open creates it.
	}
	if err != nil {
		return err
	}
	if recorded >= store.SchemaVersion {
		return nil
	}
	if _, err := os.Stat(kept); err == nil {
		logger.Printf("migrating from schema %d; keeping the copy an earlier attempt left in %s", recorded, kept)
		return nil
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	st, err := store.OpenReadOnly(path)
	if err != nil {
		return err
	}
	defer st.Close()
	if err := st.BackupTo(context.Background(), tmp); err != nil {
		os.Remove(tmp)
		return err
	}
	if err := os.Chmod(tmp, 0o600); err != nil {
		return err
	}
	// SQLite does not promise that the copy has reached the disk.
	for _, step := range []func() error{
		func() error { return syncPath(tmp) },
		func() error { return os.Rename(tmp, kept) },
		func() error { return syncPath(dataDir) },
	} {
		if err := step(); err != nil {
			return err
		}
	}
	logger.Printf("migrating from schema %d; the database as it was is in %s", recorded, kept)
	return nil
}

func syncPath(path string) error {
	f, err := os.Open(path)
	if err != nil {
		return err
	}
	defer f.Close()
	return f.Sync()
}
