import os

SECRET_KEY = "dev-only-not-secret"
DEBUG = (
    os.environ.get("DJ_DEBUG") == "1"
)  # technical 500 page when on; handler500 when off
ALLOWED_HOSTS = ["127.0.0.1", "localhost"]
INSTALLED_APPS = []
MIDDLEWARE = []
ROOT_URLCONF = "myshop.urls"
DATABASES = {}
USE_TZ = True
