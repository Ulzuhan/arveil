package server

import (
	"github.com/Ulzuhan/arveil/relay/internal/channel"
	"github.com/Ulzuhan/arveil/relay/internal/metrics"
	"github.com/Ulzuhan/arveil/relay/internal/store"
)

// storeError keeps SQL text, paths and parameters out of logs and replies.
// Callers supply a fixed operation label, never a value from a request.
func (srv *Server) storeError(id uint64, operation string, err error) channel.Frame {
	srv.noteStoreError(operation, err)
	return errFrame(id, channel.CodeInternal, "store error")
}

// noteStoreError records a storage failure that no reply can report.
func (srv *Server) noteStoreError(operation string, err error) {
	metrics.StoreErrors.Add(1)
	if srv.Logger != nil {
		srv.Logger.Printf("%s: store error (%s)", operation, store.Diagnose(err))
	}
}
