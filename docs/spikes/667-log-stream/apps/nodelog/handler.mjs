// Raw Node handler logging through pino and winston (JSON lines on stdout).
import pino from "pino";
import winston from "winston";

const log = pino({ name: "shop" });
const audit = winston.createLogger({ level: "info", transports: [new winston.transports.Console()] });

function priceOf(cart) {
  if (!("price" in cart)) throw new Error("price is missing", { cause: new TypeError("cart has no price") });
  return cart.price;
}

export function handler(req, res) {
  const path = new URL(req.url, "http://x").pathname;
  res.setHeader("content-type", "text/plain");
  if (path === "/products") {
    log.info({ count: 3 }, "served products");
    audit.info("products listed", { count: 3 });
  } else if (path === "/cart") {
    log.warn({ sku: 1042 }, "price missing, using 0");
    audit.warn("cart without price", { sku: 1042 });
  } else if (path === "/checkout") {
    try {
      priceOf({});
    } catch (err) {
      log.error({ err }, "checkout failed");
      res.statusCode = 500;
      res.end("checkout failed\n");
      return;
    }
  }
  res.end("ok\n");
}
