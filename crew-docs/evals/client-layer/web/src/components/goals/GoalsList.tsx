import { useDeleteGoal, useGetGoals } from '@/server-state/api/goals';

export const GoalsList = ({ organizationId }: { organizationId: string }) => {
    const { data: goals = [] } = useGetGoals(organizationId);
    const deleteGoal = useDeleteGoal(organizationId);

    return (
        <ul>
            {goals.map((goal) => (
                <li key={goal.id}>
                    {goal.minutesPerWeek} minutes a week
                    <button onClick={() => deleteGoal.mutate(goal.id)}>Remove</button>
                </li>
            ))}
        </ul>
    );
};
