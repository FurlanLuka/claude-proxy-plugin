import { db } from '../../lib/db';
import { sendPush } from '../../lib/push';

/** Each evening: users who have not opened Pocket Coach for three days get one push. */
export const sendPocketCoachNudges = async () => {
    const quiet = await db.query(
        `select u.id from users u where not exists (
             select 1 from pocket_coach_sessions s where s.user_id = u.id and s.started_on > current_date - 3
         ) and u.pocket_coach_nudged_on is distinct from current_date`,
        []
    );

    for (const user of quiet) {
        await sendPush(user.id, 'Your Pocket Coach is ready for a quick chat');
        await db.update('users', user.id, { pocketCoachNudgedOn: new Date() });
    }
};
