import type { Request, Response } from 'express';
import * as service from './goals.service';

export const listGoals = async (req: Request, res: Response) => {
    res.send(await service.listGoals(req.params.organizationId));
};

export const createGoal = async (req: Request, res: Response) => {
    res.status(201).send(await service.createGoal(req.params.organizationId, req.body.minutesPerWeek, req.body.groupId));
};

export const deleteGoal = async (req: Request, res: Response) => {
    await service.deleteGoal(req.params.organizationId, req.params.goalId);
    res.sendStatus(204);
};
