import { Router } from 'express';
import { router as invoices } from './invoices';
import { router as payments } from './payments';

export const v1 = Router();

v1.use('/invoices', invoices);
v1.use('/payments', payments);
