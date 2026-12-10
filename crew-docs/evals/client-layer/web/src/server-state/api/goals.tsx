import axios from 'axios';
import { useMutation, useQuery } from '@tanstack/react-query';
import { ORGANIZATIONS_API_URL, queryClient } from '..';

export interface Goal {
    id: string;
    minutesPerWeek: number;
    groupId: string;
}

export const getGoals = async (organizationId: string): Promise<Goal[]> => {
    const response = await axios.get<Goal[]>(`${ORGANIZATIONS_API_URL}/${organizationId}/goals`);

    return response.data;
};

export const useGetGoals = (organizationId: string) => {
    return useQuery({
        queryKey: ['organization', organizationId, 'goals'],
        queryFn: () => getGoals(organizationId),
    });
};

export const deleteGoal = async (organizationId: string, goalId: string) => {
    await axios.delete(`${ORGANIZATIONS_API_URL}/${organizationId}/goals/${goalId}`);
};

export const useDeleteGoal = (organizationId: string) => {
    return useMutation({
        mutationFn: (goalId: string) => deleteGoal(organizationId, goalId),
        onSuccess: () => queryClient.invalidateQueries({ queryKey: ['organization', organizationId, 'goals'] }),
    });
};
