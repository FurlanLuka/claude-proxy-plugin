import { db } from '../lib/db';
import { sendEmail } from '../lib/email';

export interface InvoiceLine {
    description: string;
    cents: number;
}

export const listForCustomer = async (customerId: string) => {
    return db.query('select * from invoices where customer_id = $1 order by due_on', [customerId]);
};

/** An invoice needs at least one line and a due date in the future. */
export const create = async (customerId: string, lines: InvoiceLine[], dueOn: string) => {
    if (lines.length === 0) {
        throw new Error('an invoice needs at least one line');
    }

    if (new Date(dueOn) <= new Date()) {
        throw new Error('due date must be in the future');
    }

    const total = lines.reduce((sum, line) => sum + line.cents, 0);

    return db.insert('invoices', { customerId, lines, dueOn, total, status: 'draft' });
};

/** Sending is allowed once: a sent invoice is locked and cannot be edited. */
export const sendToCustomer = async (invoiceId: string) => {
    const invoice = await db.find('invoices', invoiceId);

    if (invoice.status !== 'draft') {
        throw new Error('only a draft can be sent');
    }

    await sendEmail(invoice.customerEmail, 'Your invoice', `You owe ${invoice.total / 100}`);
    await db.update('invoices', invoiceId, { status: 'sent', sentAt: new Date() });
};
