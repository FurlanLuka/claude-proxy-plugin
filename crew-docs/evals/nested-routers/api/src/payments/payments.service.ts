import { db } from '../lib/db';
import { sendEmail } from '../lib/email';

/** A payment may not exceed what is still owed. Paying the rest marks the invoice paid. */
export const applyPayment = async (invoiceId: string, cents: number) => {
    const invoice = await db.find('invoices', invoiceId);
    const owed = invoice.total - invoice.paid;

    if (cents > owed) {
        throw new Error('payment exceeds the amount owed');
    }

    const payment = await db.insert('payments', { invoiceId, cents });
    const status = cents === owed ? 'paid' : 'partly_paid';
    await db.update('invoices', invoiceId, { paid: invoice.paid + cents, status });

    return payment;
};

/** Refunds within 30 days only, and the customer is told by email. */
export const refund = async (paymentId: string) => {
    const payment = await db.find('payments', paymentId);
    const ageDays = (Date.now() - payment.createdAt.getTime()) / 86_400_000;

    if (ageDays > 30) {
        throw new Error('refund window has closed');
    }

    await db.update('payments', paymentId, { refundedAt: new Date() });
    await sendEmail(payment.customerEmail, 'Refund issued', `We refunded ${payment.cents / 100}`);

    return payment;
};
