import { Router } from 'express';
import { recordPayment, refundPayment } from '../payments/payments.controller';

export const router = Router();

router.post('/', recordPayment);
router.post('/:paymentId/refund', refundPayment);
