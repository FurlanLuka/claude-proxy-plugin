import { db } from '../lib/db';
import { sendEmail } from '../lib/mail';

const CENTS_PER_SEAT_MONTH = 900;
const MIN_SEATS = 5;

export const listInvoices = async (organizationId: string) => {
    return db.query('select * from invoices where organization_id = $1 order by created_at desc', [organizationId]);
};

/** Seats are billed per month, five seats minimum, and the admin gets the invoice by email. */
export const createInvoice = async (organizationId: string, seats: number, months: number) => {
    if (seats < MIN_SEATS) {
        throw new Error('an invoice covers at least five seats');
    }

    const organization = await db.find('organizations', organizationId);
    const invoice = await db.insert('invoices', { organizationId, seats, months, cents: seats * months * CENTS_PER_SEAT_MONTH });

    await sendEmail(organization.admin_email, 'Your invoice', `Total due: ${invoice.cents / 100}`);

    return invoice;
};
