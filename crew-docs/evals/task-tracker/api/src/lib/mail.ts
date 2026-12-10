import nodemailer from "nodemailer";

const transport = nodemailer.createTransport({ host: process.env.SMTP_HOST, port: 587 });

export function sendEmail(to: string, subject: string, text: string) {
  return transport.sendMail({ from: "tasks@example.com", to, subject, text });
}
