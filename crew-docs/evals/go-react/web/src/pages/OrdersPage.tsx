import { useEffect, useState } from 'react';
import { cancelOrder, fetchOrders, placeOrder, type Order } from '../api/orders';
import { OrderForm } from '../components/OrderForm';

export const OrdersPage = ({ table }: { table: string }) => {
    const [orders, setOrders] = useState<Order[]>([]);

    const reload = () => fetchOrders(table).then(setOrders);

    useEffect(() => {
        reload();
    }, [table]);

    const submit = async (items: string[]) => {
        await placeOrder(table, items);
        await reload();
    };

    const cancel = async (id: string) => {
        await cancelOrder(id);
        await reload();
    };

    return (
        <section>
            <OrderForm onSubmit={submit} />
            <ul>
                {orders.map((order) => (
                    <li key={order.id}>
                        {order.items.join(', ')} ({order.status})
                        {order.status === 'placed' && <button onClick={() => cancel(order.id)}>Cancel</button>}
                    </li>
                ))}
            </ul>
        </section>
    );
};
