import json
import logging

from flask import Flask

app = Flask(__name__)
log = logging.getLogger("shop")


def price_of(cart):
    try:
        return cart["price"]
    except KeyError as e:
        raise ValueError("price is missing") from e


@app.get("/explicit-cause")
def explicit_cause():
    return str(price_of({}))


@app.get("/implicit-context")
def implicit_context():
    try:
        return str({}["price"])
    except KeyError:
        return str(undefined_fallback_price)  # noqa: F821  (a bug inside the except block)


@app.get("/from-none")
def from_none():
    try:
        return str({}["price"])
    except KeyError:
        raise LookupError("no price for this cart") from None


@app.get("/group")
def group():
    errors = []
    for check in (lambda: int("x"), lambda: {}["sku"], lambda: 1 / 0, lambda: [][1]):
        try:
            check()
        except Exception as e:  # noqa: BLE001
            errors.append(e)
    raise ExceptionGroup(
        "4 cart checks failed", [ExceptionGroup("parsing", errors[:2]), *errors[2:]]
    )


@app.get("/library-raise")
def library_raise():
    return json.loads("{not json")


@app.get("/config-cause")
def config_cause():
    env = {}
    try:
        return env["DB_URL"]
    except KeyError as e:
        raise RuntimeError("bad config 'DB_URL'") from e


class LoggingMiddleware:
    """A user WSGI middleware that logs and re-raises (bare raise)."""

    def __init__(self, wsgi_app):
        self.wsgi_app = wsgi_app

    def __call__(self, environ, start_response):
        try:
            return self.wsgi_app(environ, start_response)
        except Exception:
            log.exception("request failed")
            raise
