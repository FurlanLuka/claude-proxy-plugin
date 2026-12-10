package kitchen

import (
	"encoding/json"
	"net/http"

	"example.com/diner/internal/realtime"
	"example.com/diner/internal/store"
)

type handlers struct {
	db  *store.DB
	hub *realtime.Hub
}

// Register wires the kitchen screen's endpoints.
func Register(router *http.ServeMux, db *store.DB, hub *realtime.Hub) {
	h := &handlers{db: db, hub: hub}

	router.HandleFunc("GET /api/kitchen/tickets", h.listTickets)
	router.HandleFunc("POST /api/kitchen/tickets/{id}/bump", h.bumpTicket)
}

func (h *handlers) listTickets(w http.ResponseWriter, r *http.Request) {
	json.NewEncoder(w).Encode(Queue(h.db))
}

func (h *handlers) bumpTicket(w http.ResponseWriter, r *http.Request) {
	ticket, err := Bump(h.db, h.hub, r.PathValue("id"))
	if err != nil {
		http.Error(w, err.Error(), http.StatusConflict)
		return
	}

	json.NewEncoder(w).Encode(ticket)
}
