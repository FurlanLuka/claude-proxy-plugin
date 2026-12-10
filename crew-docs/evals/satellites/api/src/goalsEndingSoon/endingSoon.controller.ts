import type { Request, Response } from 'express';
import { db } from '../lib/db';

const WINDOW_DAYS = 14;

/** For staff: goals that end within two weeks and whether a follow-up goal is already planned. */
export const listGoalsEndingSoon = async (_req: Request, res: Response) => {
    const goals = await db.query(
        `select g.*, exists (
             select 1 from goals next where next.organization_id = g.organization_id and next.starts_on > g.ends_on
         ) as has_follow_up
         from goals g where g.ends_on between now() and now() + ($1 || ' days')::interval
         order by g.ends_on`,
        [WINDOW_DAYS]
    );

    res.send(goals.map(toEndingSoonRow));
};

const toEndingSoonRow = (goal: { id: string; organization_id: string; ends_on: string; has_follow_up: boolean }) => ({
    goalId: goal.id,
    organizationId: goal.organization_id,
    endsOn: goal.ends_on,
    needsFollowUp: !goal.has_follow_up,
});
