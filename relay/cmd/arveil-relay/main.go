// Command arveil-relay is the Arveil realm server: a store-and-forward relay
// that never holds E2EE keys, never joins an MLS group and never keeps a
// rooms table. See docs/ARCHITECTURE.md section 2 for its module boundaries.
//
// Phase 0, milestone M0.2: serves the Noise channel over WebSocket and
// answers Ping and EndpointListGet with a signed RealmEndpointList.
package main

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/Ulzuhan/arveil/relay/internal/endpoints"
	"github.com/Ulzuhan/arveil/relay/internal/limits"
	"github.com/Ulzuhan/arveil/relay/internal/links"
	"github.com/Ulzuhan/arveil/relay/internal/realm"
	"github.com/Ulzuhan/arveil/relay/internal/server"
	"github.com/Ulzuhan/arveil/relay/internal/store"
	"github.com/Ulzuhan/arveil/relay/internal/version"
)

func main() {
	if len(os.Args) > 1 {
		switch os.Args[1] {
		case "make-owner":
			os.Exit(makeOwnerCommand(os.Args[2:]))
		case "invite":
			os.Exit(inviteCommand(os.Args[2:]))
		case "backup":
			os.Exit(backupCommand(os.Args[2:]))
		case "restore":
			os.Exit(restoreCommand(os.Args[2:]))
		case "healthcheck":
			os.Exit(healthcheckCommand(os.Args[2:]))
		}
	}
	serve()
}

const commands = "backup, restore, invite, make-owner, healthcheck; without one, the relay serves"

// noArguments refuses what flag parsing left over. A misspelt command must not
// start a relay, nor a misplaced one work on another directory.
func noArguments(fs *flag.FlagSet) bool {
	if fs.NArg() == 0 {
		return true
	}
	fmt.Fprintf(os.Stderr, "unexpected argument %q\ncommands, always first: %s\n", fs.Arg(0), commands)
	return false
}

// advertisedFile holds the endpoint the running relay advertises first, so
// `invite` can put it in a join link without being told again. It is not a
// secret: the bootstrap line prints the same URL.
const advertisedFile = "advertised-endpoint"

// inviteCommand creates a one-use invite and prints its token, then the join
// link of ADR-012 and, on a terminal, its QR code. The relay stores only the
// token hash. Run on the admin side (loopback/LAN/tailnet).
func inviteCommand(args []string) int {
	fs := flag.NewFlagSet("invite", flag.ContinueOnError)
	dataDir := fs.String("data-dir", "./data", "relay data directory")
	ttl := fs.Duration("ttl", 24*time.Hour, "invite validity")
	uses := fs.Int("uses", 1, "number of enrollments the invite allows")
	role := fs.String("role", "member", "role granted (member or admin)")
	url := fs.String("url", "", "endpoint the link names (default: the one the relay last advertised)")
	linkBase := fs.String("link-base", links.DefaultBase, "page the join link opens")
	qrMode := fs.String("qr", "auto", "print the link as a QR code: auto (on a terminal), always or never")
	if fs.Parse(args) != nil || !noArguments(fs) {
		return 2
	}
	if *qrMode != "auto" && *qrMode != "always" && *qrMode != "never" {
		fmt.Fprintf(os.Stderr, "-qr must be auto, always or never\n")
		return 2
	}
	st, err := store.OpenExisting(filepath.Join(*dataDir, backupDB))
	if err != nil {
		fmt.Fprintf(os.Stderr, "invite: %v\n", err)
		return 1
	}
	defer st.Close()
	// Before the invitation exists: without the keys it would admit nobody.
	id, err := realm.Load(*dataDir)
	if err != nil {
		fmt.Fprintf(os.Stderr, "invite: %v\n", err)
		return 1
	}
	token := make([]byte, 32)
	if _, err := rand.Read(token); err != nil {
		fmt.Fprintf(os.Stderr, "random: %v\n", err)
		return 1
	}
	h := sha256.Sum256(token)
	if err := st.CreateInvite(context.Background(), h[:], *role, time.Now().Add(*ttl), *uses); err != nil {
		fmt.Fprintf(os.Stderr, "create invite: %v\n", err)
		return 1
	}
	fmt.Printf("invite: %s\n", hex.EncodeToString(token))

	endpoint := *url
	if endpoint == "" {
		saved, err := os.ReadFile(filepath.Join(*dataDir, advertisedFile))
		if err != nil {
			fmt.Fprintf(os.Stderr, "no join link: start the relay once or pass -url\n")
			return 0
		}
		endpoint = strings.TrimSpace(string(saved))
	}
	payload, err := links.JoinPayload(id.SigningPublic(), id.NoiseKey.Public, endpoint, token)
	if err != nil {
		fmt.Fprintf(os.Stderr, "no join link: %v\n", err)
		return 0
	}
	link := links.Link(*linkBase, "join", payload)
	fmt.Printf("link: %s\n", link)
	if *qrMode == "always" || (*qrMode == "auto" && isTerminal(os.Stdout)) {
		code, err := links.TerminalQR(link)
		if err != nil {
			fmt.Fprintf(os.Stderr, "qr: %v\n", err)
			return 0
		}
		fmt.Print(code)
	}
	return 0
}

func isTerminal(f *os.File) bool {
	info, err := f.Stat()
	return err == nil && info.Mode()&os.ModeCharDevice != 0
}

// healthcheckCommand asks the admin listener whether the relay is usable.
// It exists so a container image without a shell can still have a health
// check: the binary is the only thing in there.
func healthcheckCommand(args []string) int {
	fs := flag.NewFlagSet("healthcheck", flag.ContinueOnError)
	admin := fs.String("admin", "http://127.0.0.1:9090", "admin listener to ask")
	timeout := fs.Duration("timeout", 3*time.Second, "how long to wait")
	if fs.Parse(args) != nil || !noArguments(fs) {
		return 2
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, strings.TrimRight(*admin, "/")+server.HealthPath, nil)
	if err != nil {
		fmt.Fprintf(os.Stderr, "healthcheck: %v\n", err)
		return 2
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		fmt.Fprintf(os.Stderr, "healthcheck: %v\n", err)
		return 1
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		fmt.Fprintf(os.Stderr, "healthcheck: status %d\n", resp.StatusCode)
		return 1
	}
	fmt.Println("ok")
	return 0
}

func serve() {
	var (
		dataDir     = flag.String("data-dir", "./data", "directory holding realm.db, blobs/ and server-secrets/")
		listen      = flag.String("listen", "127.0.0.1:8447", "address to listen on (plain WebSocket; TLS is the carrier's job)")
		advertise   = flag.String("advertise", "", "comma-separated endpoints to sign, as kind=url (kinds: lan, tailnet, public, admin); default: lan=ws://<listen>"+server.ChannelPath)
		sweepEvery  = flag.Duration("sweep-interval", 5*time.Minute, "how often expired envelopes, invites, blobs and pairings are removed")
		pairTTL     = flag.Duration("pair-ttl", store.DefaultPairTTL, "how long a pairing rendezvous stays open")
		showVersion = flag.Bool("version", false, "print version and exit")

		adminListen = flag.String("admin-listen", "", "address for /healthz and /metrics (empty: not served); keep it off the tunnel")
		tlsCert     = flag.String("tls-cert", "", "certificate for serving wss:// directly (empty: plain ws, TLS is the carrier's job)")
		tlsKey      = flag.String("tls-key", "", "private key matching -tls-cert")

		maxConns     = flag.Int("max-conns", limits.Default().MaxTotal, "concurrent channels on the whole relay (0: unlimited)")
		maxPerAddr   = flag.Int("max-conns-per-addr", limits.Default().MaxPerAddr, "concurrent channels from one address (0: unlimited)")
		maxPairings  = flag.Int("max-pairings-per-addr", limits.Default().PairingsPerAddr, "pairing rendezvous one address may open per window (0: unlimited)")
		pairWindow   = flag.Duration("pairing-window", limits.Default().PairingWindow, "window for -max-pairings-per-addr")
		trustForward = flag.Bool("trust-forwarded-for", false, "read the client address from the last X-Forwarded-For entry; only when every connection comes through a proxy you trust")
		watchIdle    = flag.Duration("watch-idle", server.DefaultWatchIdle, "how long a session subscribed to activity notices may stay silent before it is closed")
	)
	flag.Parse()
	if !noArguments(flag.CommandLine) {
		os.Exit(2)
	}

	if *showVersion {
		fmt.Printf("arveil-relay %s (protocol %d)\n", version.Full(), version.Protocol)
		return
	}

	logger := log.New(os.Stderr, "arveil-relay: ", log.LstdFlags)

	id, err := loadIdentity(*dataDir)
	if err != nil {
		logger.Fatalf("%v", err)
	}
	// Only here is the database created or migrated.
	if err := copyBeforeMigration(*dataDir, logger); err != nil {
		logger.Fatalf("could not copy the database before migrating it; nothing was changed: %v", err)
	}
	st, err := store.Open(filepath.Join(*dataDir, backupDB))
	if err != nil {
		logger.Fatalf("store: %v", err)
	}
	defer st.Close()
	blobs, err := st.Blobs(*dataDir)
	if err != nil {
		logger.Fatalf("blobs: %v", err)
	}
	now := time.Now()
	if err := st.RaiseSeqFloor(context.Background(), now); err != nil {
		logger.Fatalf("mailbox numbering: %v", err)
	}
	seq, err := id.NextSequence(now)
	if err != nil {
		logger.Fatalf("endpoint sequence: %v", err)
	}
	if warning := clockWarning(seq, now); warning != "" {
		logger.Print(warning)
	}

	eps, err := parseAdvertise(*advertise, *listen, *tlsCert != "")
	if err != nil {
		logger.Fatalf("advertise: %v", err)
	}
	signed, err := endpoints.Sign(endpoints.RealmEndpointList{
		Version:             endpoints.Version,
		RealmID:             id.ID,
		Sequence:            seq,
		RealmNoisePublicKey: id.NoiseKey.Public,
		Endpoints:           eps,
	}, id.SigningKey)
	if err != nil {
		logger.Fatalf("sign endpoint list: %v", err)
	}

	srv := &server.Server{
		Identity:   id,
		Store:      st,
		Blobs:      blobs,
		SignedList: signed,
		Logger:     logger,
		PairTTL:    *pairTTL,
		Limits: limits.New(limits.Config{
			InvitationsPerAddr: limits.Default().InvitationsPerAddr,
			MaxTotal:           *maxConns,
			MaxPerAddr:         *maxPerAddr,
			PairingsPerAddr:    *maxPairings,
			PairingWindow:      *pairWindow,
		}),
		TrustForwardedFor: *trustForward,
		WatchIdle:         *watchIdle,
		ReadTimeout:       90 * time.Second,
		HandshakeTTL:      10 * time.Second,
	}

	ln, err := net.Listen("tcp", *listen)
	if err != nil {
		logger.Fatalf("listen: %v", err)
	}

	go func() {
		t := time.NewTicker(*sweepEvery)
		defer t.Stop()
		for range t.C {
			sweepOnce(context.Background(), st, blobs, logger, time.Now())
		}
	}()

	// Bootstrap line: what a device needs to reach and authenticate this
	// realm. The QR of docs/PROTOCOL.md §3 will carry the same fields.
	fmt.Printf("bootstrap: arveil-bootstrap:v0:%s:%s:%s:%s\n",
		hex.EncodeToString(id.ID),
		hex.EncodeToString(id.SigningPublic()),
		hex.EncodeToString(id.NoiseKey.Public),
		eps[0].URL)
	if err := writeFileAtomic(filepath.Join(*dataDir, advertisedFile), []byte(eps[0].URL+"\n")); err != nil {
		logger.Printf("could not record the advertised endpoint for invite links: %v", err)
	}
	logger.Printf("listening on %s, endpoint list sequence %d, realm %x, noise key %s",
		ln.Addr(), seq, id.ID, id.NoiseFingerprint())

	// Health and metrics on their own listener, only when asked for.
	if *adminListen != "" {
		adminLn, err := net.Listen("tcp", *adminListen)
		if err != nil {
			logger.Fatalf("admin listen: %v", err)
		}
		adminSrv := &http.Server{Handler: srv.AdminHandler(), ReadHeaderTimeout: 5 * time.Second}
		go func() {
			if err := adminSrv.Serve(adminLn); err != nil && err != http.ErrServerClosed {
				logger.Printf("admin listener stopped")
			}
		}()
		logger.Printf("admin listening on %s (%s, %s)", adminLn.Addr(), server.HealthPath, server.MetricsPath)
	}

	httpSrv := channelServer(srv.Handler())
	var serveErr error
	if *tlsCert != "" {
		// TLS served here, for a realm reached directly instead of through
		// a tunnel that terminates it. The Noise channel protects the
		// content either way; this only protects the metadata a passive
		// observer of the network would otherwise see.
		serveErr = httpSrv.ServeTLS(ln, *tlsCert, *tlsKey)
	} else {
		serveErr = httpSrv.Serve(ln)
	}
	if serveErr != nil && serveErr != http.ErrServerClosed {
		logger.Fatalf("serve: %v", serveErr)
	}
}

// loadIdentity creates the realm's keys on the first start and never again: a
// new key in a realm with members would lock every device out, silently. It
// runs before the database is opened, so a refusal leaves everything as it was.
func loadIdentity(dataDir string) (*realm.Identity, error) {
	id, err := realm.Load(dataDir)
	if !errors.Is(err, realm.ErrMissingKey) {
		return id, err
	}
	used, checkErr := realm.Served(dataDir)
	if checkErr == nil && !used {
		used, checkErr = store.HasMembers(filepath.Join(dataDir, backupDB))
	}
	if checkErr != nil {
		return nil, fmt.Errorf("%w, and it is not known whether anybody joined this realm: %w", err, checkErr)
	}
	if used {
		return nil, fmt.Errorf("%w. A new key would lock out every device. Restore the file from a backup; "+
			"if there is none, start with a new, empty data directory and set up every device again.", err)
	}
	return realm.Create(dataDir)
}

// clockWarning says when the clock cannot be right. Numbering follows it, and
// after a restore a slow clock would number new messages below what clients
// have already read. seq is the endpoint sequence just taken: it is ahead of
// the clock when an earlier start saw a later time.
func clockWarning(seq uint64, now time.Time) string {
	const oldestClock = 1_700_000_000 // Below this, seq counted starts.
	behind := int64(seq) - 1 - now.Unix()
	if now.Year() >= 2026 && (seq <= oldestClock || behind <= 60) {
		return ""
	}
	return fmt.Sprintf("the clock looks wrong (%s): set it and restart the relay, or after restoring a backup clients may miss new messages",
		now.UTC().Format(time.RFC3339))
}

// channelServer carries the WebSocket channel. Every client opens it with an
// HTTP/1.1 upgrade, so nothing else is offered: with TLS served here, Go would
// also negotiate HTTP/2, which no client uses.
func channelServer(handler http.Handler) *http.Server {
	protocols := new(http.Protocols)
	protocols.SetHTTP1(true)
	return &http.Server{
		Handler:           handler,
		ReadHeaderTimeout: 10 * time.Second,
		Protocols:         protocols,
	}
}

func parseAdvertise(spec, listen string, tls bool) ([]endpoints.Endpoint, error) {
	if spec == "" {
		scheme := "ws://"
		if tls {
			scheme = "wss://"
		}
		return []endpoints.Endpoint{{Kind: endpoints.KindLAN, URL: scheme + listen + server.ChannelPath, Priority: 0}}, nil
	}
	var out []endpoints.Endpoint
	for i, item := range strings.Split(spec, ",") {
		kind, url, ok := strings.Cut(strings.TrimSpace(item), "=")
		if !ok {
			return nil, fmt.Errorf("item %q is not kind=url", item)
		}
		switch kind {
		case endpoints.KindLAN, endpoints.KindTailnet, endpoints.KindPublic, endpoints.KindAdmin:
		default:
			return nil, fmt.Errorf("unknown kind %q", kind)
		}
		out = append(out, endpoints.Endpoint{Kind: kind, URL: url, Priority: uint8(i)})
	}
	return out, nil
}

func writeFileAtomic(path string, data []byte) error {
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, data, 0o644); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}
