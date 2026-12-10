package realtime

import (
	"encoding/json"
	"net/http"
	"sync"

	"golang.org/x/net/websocket"
)

// Hub pushes events to every connected screen.
type Hub struct {
	mu      sync.Mutex
	clients map[*websocket.Conn]bool
}

type envelope struct {
	Event string `json:"event"`
	Data  any    `json:"data"`
}

func NewHub() *Hub {
	return &Hub{clients: map[*websocket.Conn]bool{}}
}

// Serve upgrades a request and keeps the connection until the screen goes away.
func (h *Hub) Serve(w http.ResponseWriter, r *http.Request) {
	websocket.Handler(func(conn *websocket.Conn) {
		h.add(conn)
		defer h.remove(conn)

		var discard string
		for websocket.Message.Receive(conn, &discard) == nil {
		}
	}).ServeHTTP(w, r)
}

// Broadcast sends one named event to everyone. A screen that fails to receive is dropped.
func (h *Hub) Broadcast(event string, data any) {
	payload, _ := json.Marshal(envelope{Event: event, Data: data})

	h.mu.Lock()
	defer h.mu.Unlock()

	for conn := range h.clients {
		if _, err := conn.Write(payload); err != nil {
			delete(h.clients, conn)
		}
	}
}

func (h *Hub) add(conn *websocket.Conn) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.clients[conn] = true
}

func (h *Hub) remove(conn *websocket.Conn) {
	h.mu.Lock()
	defer h.mu.Unlock()
	delete(h.clients, conn)
}
