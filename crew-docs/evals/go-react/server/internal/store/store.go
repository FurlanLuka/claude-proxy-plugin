package store

import (
	"database/sql"
	"strings"
	"time"
)

// Order is one table's order and also the kitchen's ticket.
type Order struct {
	ID       string
	Table    string
	Items    []string
	Status   string
	PlacedAt time.Time
}

// DB wraps the SQLite file every package reads and writes.
type DB struct {
	conn *sql.DB
}

func Open(path string) *DB {
	conn, _ := sql.Open("sqlite", path)
	return &DB{conn: conn}
}

func (db *DB) OrdersWhere(where string, args ...any) []Order {
	rows, _ := db.conn.Query("select id, table_name, items, status, placed_at from orders where "+where, args...)
	defer rows.Close()

	var found []Order
	for rows.Next() {
		found = append(found, scanOrder(rows))
	}

	return found
}

func (db *DB) FindOrder(id string) Order {
	found := db.OrdersWhere("id = ?", id)
	if len(found) == 0 {
		return Order{}
	}

	return found[0]
}

func (db *DB) InsertOrder(table string, items []string) Order {
	order := Order{ID: newID(), Table: table, Items: items, Status: "placed", PlacedAt: time.Now()}
	db.conn.Exec("insert into orders values (?, ?, ?, ?, ?)", order.ID, table, strings.Join(items, ","), order.Status, order.PlacedAt)

	return order
}

func (db *DB) SetOrderStatus(id string, status string) {
	db.conn.Exec("update orders set status = ? where id = ?", status, id)
}

func scanOrder(rows *sql.Rows) Order {
	var order Order
	var items string
	rows.Scan(&order.ID, &order.Table, &items, &order.Status, &order.PlacedAt)
	order.Items = strings.Split(items, ",")

	return order
}

func newID() string {
	return time.Now().Format("20060102150405.000000")
}
