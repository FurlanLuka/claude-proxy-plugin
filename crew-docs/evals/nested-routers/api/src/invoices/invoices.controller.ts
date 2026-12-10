import type { Request, Response } from 'express';
import * as service from './invoices.service';

export const listInvoices = async (req: Request, res: Response) => {
    res.send(await service.listForCustomer(req.user.id));
};

export const createInvoice = async (req: Request, res: Response) => {
    res.status(201).send(await service.create(req.user.id, req.body.lines, req.body.dueOn));
};

export const sendInvoice = async (req: Request, res: Response) => {
    await service.sendToCustomer(req.params.invoiceId);
    res.sendStatus(202);
};
