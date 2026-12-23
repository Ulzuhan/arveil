package main

import (
	"crypto/tls"
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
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
