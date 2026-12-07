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
# What many projects add so that errors reach the console with DEBUG off.
LOGGING = {
    "version": 1,
    "disable_existing_loggers": False,
    "formatters": {"plain": {"format": "{levelname} {name}: {message}", "style": "{"}},
    "handlers": {"console": {"class": "logging.StreamHandler", "formatter": "plain"}},
    "loggers": {
        "django.request": {
            "handlers": ["console"],
            "level": "ERROR",
            "propagate": False,
        },
        "shop": {"handlers": ["console"], "level": "INFO", "propagate": False},
    },
}
