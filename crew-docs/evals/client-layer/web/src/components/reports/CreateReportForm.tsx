import { useState } from 'react';
import { useCreateReport } from '@/server-state/api/reports';

export const CreateReportForm = ({ organizationId }: { organizationId: string }) => {
    const [kind, setKind] = useState('activity');
    const [from, setFrom] = useState('');
    const [to, setTo] = useState('');
    const createReport = useCreateReport(organizationId);

    const submit = () => {
        if (from && to && from < to) {
            createReport.mutate({ kind, from, to });
        }
    };

    return (
        <form onSubmit={(event) => { event.preventDefault(); submit(); }}>
            <select value={kind} onChange={(event) => setKind(event.target.value)}>
                <option value="activity">Activity</option>
                <option value="proficiency">Proficiency</option>
                <option value="seats">Seats</option>
            </select>
            <input type="date" value={from} onChange={(event) => setFrom(event.target.value)} />
            <input type="date" value={to} onChange={(event) => setTo(event.target.value)} />
            <button type="submit" disabled={createReport.isPending}>Request report</button>
        </form>
    );
};
