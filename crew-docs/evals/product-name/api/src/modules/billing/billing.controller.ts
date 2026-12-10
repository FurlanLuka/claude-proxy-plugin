import type { Request, Response } from 'express';
import * as service from './billing.service';

export const getPlan = async (req: Request, res: Response) => {
    res.send(await service.getPlan(String(req.query.userId)));
};

export const changePlan = async (req: Request, res: Response) => {
    res.send(await service.changePlan(req.body.userId, req.body.plan));
};
