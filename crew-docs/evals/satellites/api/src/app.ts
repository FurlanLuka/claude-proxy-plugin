import express from 'express';
import cron from 'node-cron';
import * as goals from './goals/goals.controller';
import * as invoices from './invoices/invoices.controller';
import { goalProgressImage } from './goalProgressImage/image.controller';
import { listGoalsEndingSoon } from './goalsEndingSoon/endingSoon.controller';
import { remindAdminsWithoutGoal } from './goalReminders/reminders.job';
import { syncGoalStatusToMessaging } from './goalMessaging/messaging.job';

export const app = express();

app.use(express.json());

app.get('/organizations/:organizationId/goals', goals.listGoals);
app.post('/organizations/:organizationId/goals', goals.createGoal);
app.delete('/organizations/:organizationId/goals/:goalId', goals.deleteGoal);
app.get('/learners/:learnerId/goal-progress.png', goalProgressImage);
app.get('/admin/goals/ending-soon', listGoalsEndingSoon);
app.get('/organizations/:organizationId/invoices', invoices.listInvoices);
app.post('/organizations/:organizationId/invoices', invoices.createInvoice);

cron.schedule('0 8 * * *', remindAdminsWithoutGoal);
cron.schedule('*/15 * * * *', syncGoalStatusToMessaging);
