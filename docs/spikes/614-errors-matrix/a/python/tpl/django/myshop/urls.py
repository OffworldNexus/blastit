from django.urls import re_path

from . import views

urlpatterns = [re_path(r"^(?P<p>.*)$", views.dispatch)]
handler500 = "myshop.views.handler500"
