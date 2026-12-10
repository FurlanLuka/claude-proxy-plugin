package orders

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

// Register wires the order endpoints.
func Register(router *http.ServeMux, db *store.DB, hub *realtime.Hub) {
	h := &handlers{db: db, hub: hub}

	router.HandleFunc("GET /api/orders", h.listOrders)
	router.HandleFunc("POST /api/orders", h.placeOrder)
	router.HandleFunc("POST /api/orders/{id}/cancel", h.cancelOrder)
}

func (h *handlers) listOrders(w http.ResponseWriter, r *http.Request) {
	json.NewEncoder(w).Encode(OpenOrders(h.db, r.URL.Query().Get("table")))
}

func (h *handlers) placeOrder(w http.ResponseWriter, r *http.Request) {
	var draft Draft
	json.NewDecoder(r.Body).Decode(&draft)

	order, err := Place(h.db, h.hub, draft)
	if err != nil {
		http.Error(w, err.Error(), http.StatusUnprocessableEntity)
		return
	}

	json.NewEncoder(w).Encode(order)
}

func (h *handlers) cancelOrder(w http.ResponseWriter, r *http.Request) {
	if err := Cancel(h.db, h.hub, r.PathValue("id")); err != nil {
		http.Error(w, err.Error(), http.StatusConflict)
		return
	}

	w.WriteHeader(http.StatusNoContent)
}
