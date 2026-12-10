import { Router } from 'express';
import * as controller from '../invoices/invoices.controller';

export const router = Router();

router.get('/', controller.listInvoices);
router.post('/', controller.createInvoice);
router.post(
    '/:invoiceId/send',
    controller.sendInvoice
);
