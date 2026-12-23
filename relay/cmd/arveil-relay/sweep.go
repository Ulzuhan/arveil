package main

import (
	"context"
	"log"
	"time"

	"github.com/Ulzuhan/arveil/relay/internal/metrics"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

// sweepOnce removes what has expired. The three sweeps are independent: one
// that fails is logged and does not keep the others from freeing space.
func sweepOnce(ctx context.Context, st *store.Store, blobs *store.BlobStore, logger *log.Logger, now time.Time) {
	clean := true
	note := func(operation string, err error) {
		if err != nil {
			clean = false
			metrics.StoreErrors.Add(1)
			logger.Printf("%s: store error (%s)", operation, store.Diagnose(err))
		}
	}
	r, err := st.Sweep(ctx, now)
	note("sweep", err)
	nb, err := blobs.Sweep(ctx, now)
	note("blob sweep", err)
	np, err := st.SweepPairs(ctx, now)
	note("pairing sweep", err)
	metrics.EnvelopesSwept.Add(r.Envelopes)
	metrics.BlobsSwept.Add(nb)
	if clean {
		metrics.LastSweep.Store(now.Unix())
	}
	// Counts only, never identifiers.
	if r.Envelopes > 0 || r.Invites > 0 || nb > 0 || np > 0 {
		logger.Printf("sweep: %d envelope(s), %d invite(s), %d blob(s), %d pairing(s) removed", r.Envelopes, r.Invites, nb, np)
	}
}
