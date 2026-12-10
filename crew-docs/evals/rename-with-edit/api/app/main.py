from fastapi import FastAPI

from app.billing.invoices import create_invoice, list_invoices

app = FastAPI()


@app.post("/invoices")
def post_invoice(customer_id: str, amount_cents: int):
    return create_invoice(customer_id, amount_cents)


@app.get("/invoices")
def get_invoices(customer_id: str):
    return list_invoices(customer_id)
