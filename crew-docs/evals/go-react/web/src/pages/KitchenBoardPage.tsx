import { useEffect, useState } from 'react';
import { bumpTicket, fetchTickets } from '../api/kitchen';
import type { Order } from '../api/orders';
import { subscribe } from '../lib/socket';

export const KitchenBoardPage = () => {
    const [tickets, setTickets] = useState<Order[]>([]);

    useEffect(() => {
        fetchTickets().then(setTickets);

        return subscribe('kitchen.ticket.bumped', (data) => {
            const bumped = data as Order;

            setTickets((current) =>
                bumped.status === 'served'
                    ? current.filter((ticket) => ticket.id !== bumped.id)
                    : current.map((ticket) => (ticket.id === bumped.id ? bumped : ticket))
            );
        });
    }, []);

    return (
        <ol>
            {tickets.map((ticket) => (
                <li key={ticket.id} onClick={() => bumpTicket(ticket.id)}>
                    Table {ticket.table}: {ticket.items.join(', ')} ({ticket.status})
                </li>
            ))}
        </ol>
    );
};
