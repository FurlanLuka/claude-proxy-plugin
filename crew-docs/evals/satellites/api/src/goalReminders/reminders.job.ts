import { db } from '../lib/db';
import { sendEmail } from '../lib/mail';

const DAYS_AFTER_START = 3;

/** Each morning: admins whose subscription started three days ago and who set no goal get one email. */
export const remindAdminsWithoutGoal = async () => {
    const organizations = await db.query(
        `select o.id, o.admin_email from organizations o
         where o.subscription_started_on = current_date - $1::int
           and not exists (select 1 from goals g where g.organization_id = o.id)
           and o.goal_reminder_sent_at is null`,
        [DAYS_AFTER_START]
    );

    for (const organization of organizations) {
        await sendEmail(organization.admin_email, 'Set a learning goal', reminderText());
        await db.update('organizations', organization.id, { goalReminderSentAt: new Date() });
    }
};

const reminderText = () => 'Your learners study more with a weekly goal. Set one from the Goals page.';
