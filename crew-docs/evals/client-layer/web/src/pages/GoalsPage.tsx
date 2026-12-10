import { GoalsList } from '@/components/goals/GoalsList';
import { PageShell } from '@/components/layout/PageShell';

export const GoalsPage = ({ organizationId }: { organizationId: string }) => (
    <PageShell title="Goals">
        <GoalsList organizationId={organizationId} />
    </PageShell>
);
