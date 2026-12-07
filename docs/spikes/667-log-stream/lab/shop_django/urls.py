from django.db import connection
from django.http import HttpResponse
from django.template import Context, Engine
from django.urls import path


def orders(request):
    with connection.cursor() as c:
        c.execute("SELECT id FROM orders_missing")
    return HttpResponse("ok")


def template(request):
    page = Engine().from_string(
        "{% for item in cart %}{{ item.price|floatformat:'x' }}{% endfor %}"
    )
    return HttpResponse(page.render(Context({"cart": [object()]})) + str(1 / 0))


urlpatterns = [path("orders", orders), path("template", template)]
