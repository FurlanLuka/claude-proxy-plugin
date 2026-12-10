import { createTransport } from 'nodemailer';

const transport = createTransport({ host: process.env.SMTP_HOST });

export const sendEmail = async (to: string, subject: string, text: string) => {
    await transport.sendMail({ from: 'billing@example.com', to, subject, text });
};
