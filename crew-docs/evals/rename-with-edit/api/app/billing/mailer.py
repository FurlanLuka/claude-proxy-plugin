import smtplib


def deliver(to: str, subject: str, body: str) -> None:
    with smtplib.SMTP("localhost") as smtp:
        smtp.sendmail("billing@example.com", [to], f"Subject: {subject}\n\n{body}")
