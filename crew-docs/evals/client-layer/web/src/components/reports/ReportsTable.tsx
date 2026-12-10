import { reportDownloadUrl, useGetReports } from '@/server-state/api/reports';

export const ReportsTable = ({ organizationId }: { organizationId: string }) => {
    const { data: reports = [], isLoading } = useGetReports(organizationId);

    if (isLoading) {
        return <p>Loading reports…</p>;
    }

    return (
        <table>
            <tbody>
                {reports.map((report) => (
                    <tr key={report.id}>
                        <td>{report.kind}</td>
                        <td>{report.status}</td>
                        <td>{report.status === 'ready' && <a href={reportDownloadUrl(organizationId, report.id)}>Download</a>}</td>
                    </tr>
                ))}
            </tbody>
        </table>
    );
};
