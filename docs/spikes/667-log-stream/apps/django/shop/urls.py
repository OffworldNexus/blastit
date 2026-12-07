from django.urls import path

from . import views

urlpatterns = [
    path("products", views.products),
    path("cart", views.cart),
    path("checkout", views.checkout),
    path("orders", views.orders),
    path("ok", views.ok),
]
