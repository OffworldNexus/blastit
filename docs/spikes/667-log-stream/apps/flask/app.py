import logging
from flask import Flask
app = Flask(__name__)
logging.basicConfig(level=logging.INFO)
log = logging.getLogger("shop")

def price_of(cart):
    try:
        return cart["price"]
    except KeyError as e:
        raise ValueError("price is missing") from e

@app.get("/products")
def products():
    print("listing 3 products")
    log.info("served %d products", 3)
    return "ok\n"

@app.get("/cart")
def cart():
    log.warning("price missing for sku 1042, using 0")
    return "ok\n"

@app.get("/checkout")
def checkout():
    return str(price_of({}))
