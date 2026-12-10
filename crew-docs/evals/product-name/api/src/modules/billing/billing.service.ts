import { db } from '../../lib/db';
import { sendPush } from '../../lib/push';

const PLANS = ['free', 'monthly', 'yearly'];

export const getPlan = async (userId: string) => {
    const user = await db.find('users', userId);

    return { plan: user.plan, renewsOn: user.renews_on };
};

/** Moving to a paid plan starts today; moving to free takes effect when the paid period ends. */
export const changePlan = async (userId: string, plan: string) => {
    if (!PLANS.includes(plan)) {
        throw new Error('unknown plan');
    }

    const user = await db.find('users', userId);
    const startsOn = plan === 'free' ? user.renews_on : new Date();

    await db.update('users', userId, { pendingPlan: plan, pendingPlanStartsOn: startsOn });
    await sendPush(userId, `Your plan changes to ${plan}`);

    return { plan, startsOn };
};
