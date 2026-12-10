import type { Request, Response } from 'express';
import * as service from './pocketCoach.service';

export const startPocketCoachSession = async (req: Request, res: Response) => {
    res.status(201).send(await service.startPocketCoachSession(req.body.userId, req.body.topic));
};

export const addPocketCoachTurn = async (req: Request, res: Response) => {
    res.send(await service.addPocketCoachTurn(req.params.sessionId, req.body.text));
};

export const finishPocketCoachSession = async (req: Request, res: Response) => {
    res.send(await service.finishPocketCoachSession(req.params.sessionId));
};

export const getPocketCoachSummary = async (req: Request, res: Response) => {
    res.send(await service.getPocketCoachSummary(req.params.sessionId));
};
