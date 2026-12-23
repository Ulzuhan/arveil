package main

import (
	"crypto/tls"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"
)

func TestTLSChannelNegotiatesOnlyHTTP1(t *testing.T) {
	// httptest supplies a certificate; the server under test is ours.
	fixture := httptest.NewTLSServer(http.NotFoundHandler())
	certificates := fixture.TLS.Certificates
	fixture.Close()

	srv := channelServer(http.NotFoundHandler())
	srv.TLSConfig = &tls.Config{Certificates: certificates}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	go srv.ServeTLS(listener, "", "")
	t.Cleanup(func() { srv.Close() })

	conn, err := tls.Dial("tcp", listener.Addr().String(), &tls.Config{
		InsecureSkipVerify: true, NextProtos: []string{"h2", "http/1.1"},
	})
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if got := conn.ConnectionState().NegotiatedProtocol; got != "http/1.1" {
		t.Fatalf("negotiated %q, want http/1.1", got)
	}
}

func TestClockWarning(t *testing.T) {
	now := time.Date(2026, 12, 23, 0, 0, 0, 0, time.UTC)
	at := uint64(now.Unix())
	for name, tc := range map[string]struct {
		seq  uint64
		now  time.Time
		warn bool
	}{
		"in time":                   {at, now, false},
		"restarted a few times":     {at + 20, now, false},
		"an hour behind":            {at + 3600, now, true},
		"before the relay existed":  {42, time.Date(1970, 1, 1, 0, 0, 9, 0, time.UTC), true},
		"sequence of older relays":  {42, now, false},
		"exactly a minute is right": {at + 61, now, false},
	} {
		if got := clockWarning(tc.seq, tc.now); (got != "") != tc.warn {
			t.Errorf("%s: %q", name, got)
		}
	}
}
