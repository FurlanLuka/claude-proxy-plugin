import express from 'express';
import cron from 'node-cron';
import * as pocketCoach from './modules/pocketCoach/pocketCoach.controller';
import { sendPocketCoachNudges } from './modules/pocketCoach/pocketCoachNudges.job';
import * as billing from './modules/billing/billing.controller';

export const app = express();

app.use(express.json());

app.post('/pocket-coach/sessions', pocketCoach.startPocketCoachSession);
app.post('/pocket-coach/sessions/:sessionId/turns', pocketCoach.addPocketCoachTurn);
app.post('/pocket-coach/sessions/:sessionId/finish', pocketCoach.finishPocketCoachSession);
app.get('/pocket-coach/sessions/:sessionId/summary', pocketCoach.getPocketCoachSummary);
app.get('/billing/plan', billing.getPlan);
app.post('/billing/plan', billing.changePlan);

cron.schedule('0 18 * * *', sendPocketCoachNudges);
