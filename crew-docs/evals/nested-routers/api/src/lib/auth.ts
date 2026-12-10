import type { NextFunction, Request, Response } from 'express';
import { verify } from 'jsonwebtoken';

export const requireUser = (req: Request, res: Response, next: NextFunction) => {
    const token = req.headers.authorization?.replace('Bearer ', '');

    if (!token) {
        res.sendStatus(401);
        return;
    }

    req.user = verify(token, process.env.JWT_SECRET ?? '') as Request['user'];
    next();
};
