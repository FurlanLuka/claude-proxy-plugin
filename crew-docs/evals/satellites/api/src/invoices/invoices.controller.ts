import type { Request, Response } from 'express';
import * as service from './invoices.service';

export const listInvoices = async (req: Request, res: Response) => {
    res.send(await service.listInvoices(req.params.organizationId));
};

export const createInvoice = async (req: Request, res: Response) => {
    res.status(201).send(await service.createInvoice(req.params.organizationId, req.body.seats, req.body.months));
};
