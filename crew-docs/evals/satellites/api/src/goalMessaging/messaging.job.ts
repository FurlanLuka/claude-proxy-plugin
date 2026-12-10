import { db } from '../lib/db';

const MESSAGING_URL = process.env.MESSAGING_URL ?? '';

/** Every 15 minutes: tell the customer-messaging tool each learner's goal status, so campaigns can react. */
export const syncGoalStatusToMessaging = async () => {
    const changed = await db.query('select * from goal_progress where updated_at > synced_at or synced_at is null', []);

    for (const progress of changed) {
        await postAttributes(progress.learner_id, {
            goalMinutesPerWeek: progress.minutes_per_week,
            goalMinutesThisWeek: progress.minutes_this_week,
            goalReached: progress.minutes_this_week >= progress.minutes_per_week,
        });
        await db.update('goal_progress', progress.learner_id, { syncedAt: new Date() });
    }
};

const postAttributes = async (learnerId: string, attributes: Record<string, unknown>) => {
    await fetch(`${MESSAGING_URL}/people/${learnerId}`, {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(attributes),
    });
};
