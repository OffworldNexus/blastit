import structlog
log = structlog.get_logger("shop")

def price_of(cart):
    try:
        return cart["price"]
    except KeyError as e:
        raise ValueError("price is missing") from e

def application(environ, start_response):
    path = environ["PATH_INFO"]
    status = "200 OK"
    if path == "/products":
        print("listing 3 products")
        log.info("served products", count=3)
    elif path == "/cart":
        log.warning("price missing", sku=1042)
    elif path == "/checkout":
        try:
            price_of({})
        except ValueError:
            log.exception("checkout failed")
            status = "500 Internal Server Error"
    start_response(status, [("Content-Type", "text/plain")])
    return [b"ok\n"]
