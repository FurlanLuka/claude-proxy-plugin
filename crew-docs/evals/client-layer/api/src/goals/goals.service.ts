import { db } from '../lib/db';

const MIN_MINUTES = 10;
const MAX_MINUTES = 600;

export const listGoals = async (organizationId: string) => {
    return db.query('select * from goals where organization_id = $1', [organizationId]);
};

/** A weekly study goal of 10 to 600 minutes. A group has at most one goal at a time. */
export const createGoal = async (organizationId: string, minutesPerWeek: number, groupId: string) => {
    if (minutesPerWeek < MIN_MINUTES || minutesPerWeek > MAX_MINUTES) {
        throw new Error('a goal is between 10 and 600 minutes a week');
    }

    const existing = await db.query('select id from goals where group_id = $1', [groupId]);

    if (existing.length > 0) {
        throw new Error('this group already has a goal');
    }

    return db.insert('goals', { organizationId, minutesPerWeek, groupId });
};

export const deleteGoal = async (organizationId: string, goalId: string) => {
    const goal = await db.find('goals', goalId);

    if (goal.organizationId !== organizationId) {
        throw new Error('goal not found');
    }

    await db.remove('goals', goalId);
};
