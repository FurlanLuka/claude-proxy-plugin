/** Every order endpoint the tablet calls, by name. */
export const ENDPOINTS = {
    orderList: '/api/orders',
    orderPlace: '/api/orders',
    orderCancel: (id: string) => `/api/orders/${id}/cancel`,
};

export const KITCHEN_API_URL = `${import.meta.env.VITE_API_HOST}/api/kitchen`;
