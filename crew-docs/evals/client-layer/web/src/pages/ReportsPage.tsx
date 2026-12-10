import { ReportsTable } from '@/components/reports/ReportsTable';
import { CreateReportForm } from '@/components/reports/CreateReportForm';
import { PageShell } from '@/components/layout/PageShell';

export const ReportsPage = ({ organizationId }: { organizationId: string }) => (
    <PageShell title="Reports">
        <CreateReportForm organizationId={organizationId} />
        <ReportsTable organizationId={organizationId} />
    </PageShell>
);
