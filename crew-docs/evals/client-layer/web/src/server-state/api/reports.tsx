import axios from 'axios';
import { useMutation, useQuery } from '@tanstack/react-query';
import { ORGANIZATIONS_API_URL, queryClient } from '..';

export interface Report {
    id: string;
    kind: 'activity' | 'proficiency' | 'seats';
    status: 'pending' | 'ready' | 'failed';
}

export const getReports = async (organizationId: string): Promise<Report[]> => {
    const response = await axios.get<Report[]>(`${ORGANIZATIONS_API_URL}/${organizationId}/reports`);

    return response.data;
};

export const useGetReports = (organizationId: string) => {
    return useQuery({
        queryKey: ['organization', organizationId, 'reports'],
        queryFn: () => getReports(organizationId),
    });
};

export const createReport = async (organizationId: string, kind: string, from: string, to: string) => {
    const response = await axios.post<Report>(`${ORGANIZATIONS_API_URL}/${organizationId}/reports`, { kind, from, to });

    return response.data;
};

export const useCreateReport = (organizationId: string) => {
    return useMutation({
        mutationFn: (input: { kind: string; from: string; to: string }) =>
            createReport(organizationId, input.kind, input.from, input.to),
        onSuccess: () => queryClient.invalidateQueries({ queryKey: ['organization', organizationId, 'reports'] }),
    });
};

export const reportDownloadUrl = (organizationId: string, reportId: string) =>
    `${ORGANIZATIONS_API_URL}/${organizationId}/reports/${reportId}/download`;
