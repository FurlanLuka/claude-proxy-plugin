import { db } from '../lib/db';

const MIN_MINUTES = 10;
const MAX_MINUTES = 600;

export interface Goal {
    id: string;
    organizationId: string;
    minutesPerWeek: number;
    endsOn: string;
}

export const listGoals = async (organizationId: string): Promise<Goal[]> => {
    return db.query('select * from goals where organization_id = $1', [organizationId]);
};

/** A weekly study goal of 10 to 600 minutes with an end date. An organization has one active goal. */
export const createGoal = async (organizationId: string, minutesPerWeek: number, endsOn: string) => {
    if (minutesPerWeek < MIN_MINUTES || minutesPerWeek > MAX_MINUTES) {
        throw new Error('a goal is between 10 and 600 minutes a week');
    }

    if (new Date(endsOn) <= new Date()) {
        throw new Error('a goal ends in the future');
    }

    const active = await db.query('select id from goals where organization_id = $1 and ends_on > now()', [organizationId]);

    if (active.length > 0) {
        throw new Error('this organization already has an active goal');
    }

    return db.insert('goals', { organizationId, minutesPerWeek, endsOn });
};

export const deleteGoal = async (organizationId: string, goalId: string) => {
    const goal = await db.find('goals', goalId);

    if (goal.organizationId !== organizationId) {
        throw new Error('goal not found');
    }

    await db.remove('goals', goalId);
};
