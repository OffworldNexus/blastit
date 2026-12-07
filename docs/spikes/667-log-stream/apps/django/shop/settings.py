SECRET_KEY = "dev-only-not-secret"
DEBUG = False
ALLOWED_HOSTS = ["*"]
ROOT_URLCONF = "shop.urls"
INSTALLED_APPS = []
MIDDLEWARE = []
DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.sqlite3",
        "NAME": "/tmp/claude-1000/-home-remy-offworld-nexus-blastit/1834de47-b4f8-4bae-bc69-557bd4b0d98f/scratchpad/ls667/django.sqlite3",
    }
}
USE_TZ = True
