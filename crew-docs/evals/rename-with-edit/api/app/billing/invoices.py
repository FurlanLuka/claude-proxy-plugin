from app.billing.mailer import deliver
from app.billing.store import invoices_for, save_invoice


def create_invoice(customer_id: str, amount_cents: int) -> dict:
    invoice = save_invoice({"customer_id": customer_id, "amount_cents": amount_cents, "status": "open"})
    send_invoice_email(invoice)
    return invoice


def list_invoices(customer_id: str) -> list[dict]:
    return invoices_for(customer_id)


def send_invoice_email(invoice: dict) -> None:
    amount = invoice["amount_cents"] / 100
    deliver(f"{invoice['customer_id']}@customers.example.com", "Your invoice", f"You owe ${amount:.2f}.")
