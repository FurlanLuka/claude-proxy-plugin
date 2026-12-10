import { ENDPOINTS } from './endpoints';
import { request } from '../lib/http';

export interface Order {
    id: string;
    table: string;
    items: string[];
    status: 'placed' | 'cooking' | 'served' | 'cancelled';
}

export const fetchOrders = (table: string) => request<Order[]>('GET', `${ENDPOINTS.orderList}?table=${table}`);

export const placeOrder = (table: string, items: string[]) => request<Order>('POST', ENDPOINTS.orderPlace, { table, items });

export const cancelOrder = (id: string) => request<void>('POST', ENDPOINTS.orderCancel(id));
