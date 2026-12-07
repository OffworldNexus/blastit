import logging
from fastapi import FastAPI
app = FastAPI()
log = logging.getLogger("uvicorn.error")

def price_of(cart):
    try:
        return cart["price"]
    except KeyError as e:
        raise ValueError("price is missing") from e

@app.get("/products")
def products():
    print("listing 3 products")
    log.info("served %d products", 3)
    return "ok"

@app.get("/cart")
def cart():
    log.warning("price missing for sku 1042, using 0")
    return "ok"

@app.get("/checkout")
def checkout():
    return price_of({})

@app.get("/ok")
def ok():
    return "ok"
