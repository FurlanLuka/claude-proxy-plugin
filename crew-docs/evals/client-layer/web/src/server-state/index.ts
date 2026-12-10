import { QueryClient } from '@tanstack/react-query';

export const API_URL = import.meta.env.VITE_API_URL ?? '';
export const ORGANIZATIONS_API_URL = `${API_URL}/v1/organizations`;

export const queryClient = new QueryClient();
