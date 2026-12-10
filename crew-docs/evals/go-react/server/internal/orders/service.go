package orders

import (
	"errors"

	"example.com/diner/internal/realtime"
	"example.com/diner/internal/store"
)

// Draft is what the waiter's tablet sends.
type Draft struct {
	Table string   `json:"table"`
	Items []string `json:"items"`
}

// MaxItemsPerOrder keeps one ticket readable on the kitchen screen.
const MaxItemsPerOrder = 12

// OpenOrders lists a table's orders that are not served or cancelled.
func OpenOrders(db *store.DB, table string) []store.Order {
	return db.OrdersWhere("table_name = ? and status in ('placed','cooking')", table)
}

// Place saves an order and tells the kitchen. An order needs a table and one to twelve items.
func Place(db *store.DB, hub *realtime.Hub, draft Draft) (store.Order, error) {
	if draft.Table == "" {
		return store.Order{}, errors.New("an order needs a table")
	}

	if len(draft.Items) == 0 || len(draft.Items) > MaxItemsPerOrder {
		return store.Order{}, errors.New("an order has between one and twelve items")
	}

	order := db.InsertOrder(draft.Table, draft.Items)
	hub.Broadcast("order.placed", order)

	return order, nil
}

// Cancel is only allowed before the kitchen starts cooking.
func Cancel(db *store.DB, hub *realtime.Hub, id string) error {
	order := db.FindOrder(id)

	if order.Status != "placed" {
		return errors.New("the kitchen already started this order")
	}

	db.SetOrderStatus(id, "cancelled")
	hub.Broadcast("order.cancelled", order)

	return nil
}
