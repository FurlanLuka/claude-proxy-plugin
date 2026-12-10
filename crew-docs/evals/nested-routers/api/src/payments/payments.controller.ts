import type { Request, Response } from 'express';
import { applyPayment, refund } from './payments.service';

export const recordPayment = async (req: Request, res: Response) => {
    res.status(201).send(await applyPayment(req.body.invoiceId, req.body.cents));
};

export const refundPayment = async (req: Request, res: Response) => {
    res.send(await refund(req.params.paymentId));
};
