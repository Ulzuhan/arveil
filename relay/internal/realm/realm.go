// Package realm holds the relay's own identity: the Ed25519 signing key that
// authenticates endpoint lists and the X25519 static key of the Noise
// channel. Both live under <data-dir>/server-secrets and are created on
// the first start only: with another key, no enrolled device could return.
// They are operational secrets, never personal ones.
package realm

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"time"

	"github.com/flynn/noise"

	"github.com/Ulzuhan/arveil/relay/internal/channel"
)

const (
	secretsDir     = "server-secrets"
	signingKeyFile = "realm-signing.key" // 32-byte Ed25519 seed
	noiseKeyFile   = "realm-noise.key"   // 32-byte X25519 private key
	sequenceFile   = "endpoint-sequence" // decimal, monotonic

	keyBytes = 32

	realmIDContext = "arveil/realm-id/v1"
)

// Identity is the loaded realm identity.
type Identity struct {
	SigningKey ed25519.PrivateKey
	NoiseKey   noise.DHKey
	// ID = SHA-256(realmIDContext || signing public key).
	ID  []byte
	dir string
}

// ErrMissingKey reports a realm key that is not there. Load never replaces it.
var ErrMissingKey = errors.New("realm key missing")

// Load reads the identity under dataDir and changes nothing.
func Load(dataDir string) (*Identity, error) {
	dir := filepath.Join(dataDir, secretsDir)
	seed, err := readKey(dir, signingKeyFile)
	if err != nil {
		return nil, err
	}
	priv := ed25519.NewKeyFromSeed(seed)

	nk, err := readKey(dir, noiseKeyFile)
	if err != nil {
		return nil, err
	}
	noiseKey, err := channel.StaticKeypairFromPrivate(nk)
	if err != nil {
		return nil, err
	}

	h := sha256.New()
	h.Write([]byte(realmIDContext))
	h.Write(priv.Public().(ed25519.PublicKey))

	return &Identity{SigningKey: priv, NoiseKey: noiseKey, ID: h.Sum(nil), dir: dir}, nil
}

// Create makes the keys dataDir lacks, for a realm nobody has joined yet, and
// loads the identity.
func Create(dataDir string) (*Identity, error) {
	dir := filepath.Join(dataDir, secretsDir)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, err
	}
	for _, name := range []string{signingKeyFile, noiseKeyFile} {
		if _, err := readKey(dir, name); !errors.Is(err, ErrMissingKey) {
			if err != nil {
				return nil, err
			}
			continue
		}
		key := make([]byte, keyBytes)
		if _, err := rand.Read(key); err != nil {
			return nil, err
		}
		if err := writeAtomic(filepath.Join(dir, name), key, 0o600); err != nil {
			return nil, err
		}
	}
	return Load(dataDir)
}

// Served reports whether a relay has already served this realm: the endpoint
// sequence is first written when it is about to.
func Served(dataDir string) (bool, error) {
	_, err := os.Stat(filepath.Join(dataDir, secretsDir, sequenceFile))
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	return err == nil, err
}

// NoiseFingerprint names the Noise key in a log, to compare two starts.
func (i *Identity) NoiseFingerprint() string {
	h := sha256.Sum256(i.NoiseKey.Public)
	return hex.EncodeToString(h[:4])
}

// SigningPublic is the realm's Ed25519 public key.
func (i *Identity) SigningPublic() ed25519.PublicKey {
	return i.SigningKey.Public().(ed25519.PublicKey)
}

// NextSequence raises and persists the endpoint list sequence, on every start.
// Clients refuse a list whose number is not above the last one they saw, so it
// follows the clock: a realm restored from a backup continues above whatever
// it had signed since, without anybody keeping the counter by hand.
func (i *Identity) NextSequence(now time.Time) (uint64, error) {
	path := filepath.Join(i.dir, sequenceFile)
	var seq uint64
	if b, err := os.ReadFile(path); err == nil {
		if _, err := fmt.Sscanf(string(b), "%d", &seq); err != nil {
			return 0, fmt.Errorf("endpoint sequence file corrupt: %w", err)
		}
	} else if !errors.Is(err, os.ErrNotExist) {
		return 0, err
	}
	seq = max(seq+1, uint64(max(now.Unix(), 0)))
	if err := writeAtomic(path, []byte(fmt.Sprintf("%d\n", seq)), 0o600); err != nil {
		return 0, err
	}
	return seq, nil
}

func readKey(dir, name string) ([]byte, error) {
	b, err := os.ReadFile(filepath.Join(dir, name))
	if errors.Is(err, os.ErrNotExist) {
		return nil, fmt.Errorf("%w: %s/%s", ErrMissingKey, secretsDir, name)
	}
	if err != nil {
		return nil, err
	}
	if len(b) != keyBytes {
		return nil, fmt.Errorf("%s/%s: expected %d bytes, got %d", secretsDir, name, keyBytes, len(b))
	}
	return b, nil
}

func writeAtomic(path string, data []byte, mode os.FileMode) error {
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, data, mode); err != nil {
		return err
	}
	f, err := os.Open(tmp)
	if err != nil {
		return err
	}
	if err := f.Sync(); err != nil {
		f.Close()
		return err
	}
	f.Close()
	return os.Rename(tmp, path)
}
