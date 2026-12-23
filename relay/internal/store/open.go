package store

import (
	"database/sql"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// Open is for the relay that serves: it creates and migrates. The commands an
// operator runs beside it use the functions here, which do neither, so a newer
// binary never changes a database that an older relay is still serving.

// ErrNoRealm reports a data directory without a database.
var ErrNoRealm = errors.New("realm.db not found; check -data-dir")

// OpenReadOnly opens an existing database of any schema version for reading.
func OpenReadOnly(path string) (*Store, error) {
	return openAsIs(path, "mode=ro&"+connectionPragmas)
}

// OpenExisting opens a database this binary can write to as it is.
func OpenExisting(path string) (*Store, error) {
	recorded, err := RecordedSchema(path)
	if err != nil {
		return nil, err
	}
	if recorded > SchemaVersion {
		return nil, tooNew(recorded)
	}
	if recorded < SchemaVersion {
		return nil, fmt.Errorf(
			"the database is at schema %d and this command needs %d; start the relay with this version first",
			recorded, SchemaVersion)
	}
	return openAsIs(path, "mode=rw&"+connectionOptions)
}

// RecordedSchema is the newest version noted in the database, or 0 if it has
// no record of versions.
func RecordedSchema(path string) (int, error) {
	s, err := OpenReadOnly(path)
	if err != nil {
		return 0, err
	}
	defer s.Close()
	return s.recordedSchema()
}

func (s *Store) recordedSchema() (int, error) {
	var highest sql.NullInt64
	err := s.db.QueryRow(`SELECT MAX(version) FROM schema_migrations`).Scan(&highest)
	if err != nil && strings.Contains(err.Error(), "no such table") {
		return 0, nil
	}
	return int(highest.Int64), err
}

// HasMembers reports whether anybody ever joined the realm of the database at
// path. A database that does not exist yet has no members.
func HasMembers(path string) (bool, error) {
	s, err := OpenReadOnly(path)
	if errors.Is(err, ErrNoRealm) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	defer s.Close()
	var members bool
	err = s.db.QueryRow(`SELECT EXISTS (SELECT 1 FROM realm_memberships)`).Scan(&members)
	if err != nil && strings.Contains(err.Error(), "no such table") {
		return false, nil
	}
	return members, err
}

func tooNew(recorded int) error {
	return fmt.Errorf("%w: the database is at version %d and this relay understands %d",
		ErrSchemaTooNew, recorded, SchemaVersion)
}

func openAsIs(path, options string) (*Store, error) {
	if _, err := os.Stat(path); errors.Is(err, os.ErrNotExist) {
		return nil, fmt.Errorf("no realm at %s: %w", filepath.Dir(path), ErrNoRealm)
	} else if err != nil {
		return nil, err
	}
	db, err := sql.Open("sqlite", "file:"+path+"?"+options)
	if err != nil {
		return nil, err
	}
	s := &Store{db: db}
	if err := s.checkVersion(); err != nil {
		db.Close()
		return nil, err
	}
	return s, nil
}
