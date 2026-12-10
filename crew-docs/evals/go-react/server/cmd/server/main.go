package main

import (
	"log"
	"net/http"

	"example.com/diner/internal/kitchen"
	"example.com/diner/internal/orders"
	"example.com/diner/internal/realtime"
	"example.com/diner/internal/store"
)

func main() {
	db := store.Open("diner.db")
	hub := realtime.NewHub()
	router := http.NewServeMux()

	orders.Register(router, db, hub)
	kitchen.Register(router, db, hub)
	router.HandleFunc("/ws", hub.Serve)

	log.Fatal(http.ListenAndServe(":8080", router))
}
