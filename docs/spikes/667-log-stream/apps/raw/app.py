import logging, sys
logging.basicConfig(level=logging.INFO)
log = logging.getLogger("shop")

def price_of(cart):
    try:
        return cart["price"]
    except KeyError as e:
        raise ValueError("price is missing") from e

def application(environ, start_response):
    path = environ["PATH_INFO"]
    if path == "/products":
        print("listing 3 products")
        log.info("served %d products", 3)
    elif path == "/cart":
        log.warning("price missing for sku 1042, using 0")
    elif path == "/checkout":
        price_of({})
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"ok\n"]
