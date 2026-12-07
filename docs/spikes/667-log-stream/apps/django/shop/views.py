import logging

from django.db import connection
from django.http import HttpResponse

log = logging.getLogger("shop")


def price_of(cart):
    try:
        return cart["price"]
    except KeyError as e:
        raise ValueError("price is missing") from e


def products(request):
    print("listing 3 products")
    log.warning("served %d products", 3)
    return HttpResponse("ok\n")


def cart(request):
    log.warning("price missing for sku 1042, using 0")
    return HttpResponse("ok\n")


def checkout(request):
    return HttpResponse(str(price_of({})))


def orders(request):
    with connection.cursor() as c:
        c.execute("SELECT id FROM orders_missing")
    return HttpResponse("ok\n")


def ok(request):
    return HttpResponse("ok\n")
