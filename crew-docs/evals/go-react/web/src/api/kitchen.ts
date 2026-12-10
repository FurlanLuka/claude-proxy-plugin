import { KITCHEN_API_URL } from './endpoints';
import type { Order } from './orders';
import { request } from '../lib/http';

export const fetchTickets = () => request<Order[]>('GET', `${KITCHEN_API_URL}/tickets`);

export const bumpTicket = (id: string) => request<Order>('POST', `${KITCHEN_API_URL}/tickets/${id}/bump`);
