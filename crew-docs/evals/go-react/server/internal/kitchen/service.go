package kitchen

import (
	"errors"
	"sort"

	"example.com/diner/internal/realtime"
	"example.com/diner/internal/store"
)

// Queue is what the cooks see: oldest first, served and cancelled orders left out.
func Queue(db *store.DB) []store.Order {
	tickets := db.OrdersWhere("status in ('placed','cooking')")
	sort.Slice(tickets, func(a, b int) bool { return tickets[a].PlacedAt.Before(tickets[b].PlacedAt) })

	return tickets
}

// Bump moves a ticket one step: placed, then cooking, then served. Every screen hears about it.
func Bump(db *store.DB, hub *realtime.Hub, id string) (store.Order, error) {
	ticket := db.FindOrder(id)
	next, ok := nextStatus(ticket.Status)

	if !ok {
		return ticket, errors.New("this ticket is already closed")
	}

	db.SetOrderStatus(id, next)
	ticket.Status = next
	hub.Broadcast("kitchen.ticket.bumped", ticket)

	return ticket, nil
}

func nextStatus(status string) (string, bool) {
	switch status {
	case "placed":
		return "cooking", true
	case "cooking":
		return "served", true
	default:
		return "", false
	}
}
