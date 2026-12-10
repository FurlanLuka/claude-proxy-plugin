_invoices: dict[str, list[dict]] = {}


def save_invoice(invoice: dict) -> dict:
    _invoices.setdefault(invoice["customer_id"], []).append(invoice)
    return invoice


def invoices_for(customer_id: str) -> list[dict]:
    return list(_invoices.get(customer_id, []))
