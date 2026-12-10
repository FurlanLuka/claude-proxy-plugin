import type { Request, Response } from 'express';
import * as service from './reports.service';

export const listReports = async (req: Request, res: Response) => {
    res.send(await service.listForOrganization(req.params.organizationId));
};

export const createReport = async (req: Request, res: Response) => {
    res.status(202).send(await service.requestReport(req.params.organizationId, req.body.kind, req.body.from, req.body.to));
};

export const downloadReport = async (req: Request, res: Response) => {
    res.redirect(await service.downloadLink(req.params.organizationId, req.params.reportId));
};
