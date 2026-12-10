import { Router } from 'express';
import * as reports from '../reports/reports.controller';
import * as goals from '../goals/goals.controller';

export const organizations = Router();

organizations.get('/:organizationId/reports', reports.listReports);
organizations.post('/:organizationId/reports', reports.createReport);
organizations.get('/:organizationId/reports/:reportId/download', reports.downloadReport);
organizations.get('/:organizationId/goals', goals.listGoals);
organizations.post('/:organizationId/goals', goals.createGoal);
organizations.delete('/:organizationId/goals/:goalId', goals.deleteGoal);
