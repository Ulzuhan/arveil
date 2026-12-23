package server

import "sync"

// handedMarks remembers, per mailbox, the highest envelope number its owner
// has been given since the relay started. What lies above it is mail the
// device does not know about, which is what an activity notice is for. It is
// kept in memory only: without a mark, the relay falls back to announcing a
// mailbox that stops being empty.
type handedMarks struct {
	mu sync.Mutex
	up map[string]uint64
}

// record raises the mark. It never lowers it: a client may read its mailbox
// again from the beginning.
func (h *handedMarks) record(mailboxID []byte, seq uint64) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.up == nil {
		h.up = map[string]uint64{}
	}
	if seq > h.up[string(mailboxID)] {
		h.up[string(mailboxID)] = seq
	}
}

// upTo is the mark, or 0 when the mailbox has not been read yet.
func (h *handedMarks) upTo(mailboxID []byte) uint64 {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.up[string(mailboxID)]
}
