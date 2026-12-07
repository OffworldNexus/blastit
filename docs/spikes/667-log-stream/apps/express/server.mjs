// Express with pino (JSON to stdout) and winston (JSON to stdout), as many apps ship.
import express from "express";
import pino from "pino";
import winston from "winston";

const log = pino({ name: "shop" });
const audit = winston.createLogger({ level: "info", transports: [new winston.transports.Console()] });

function priceOf(cart) {
  if (!("price" in cart)) throw new Error("price is missing", { cause: new TypeError("cart has no price") });
  return cart.price;
}

const app = express();
app.get("/products", (req, res) => {
  console.log("listing 3 products");
  log.info({ count: 3 }, "served products");
  audit.info("products listed", { count: 3 });
  res.send("ok\n");
});
app.get("/cart", (req, res) => {
  log.warn({ sku: 1042 }, "price missing, using 0");
  res.send("ok\n");
});
app.get("/checkout", (req, res) => {
  try {
    priceOf({});
  } catch (err) {
    log.error({ err }, "checkout failed");
    res.status(500).send("checkout failed\n");
  }
});
app.get("/boom", () => {
  priceOf({});
});
app.get("/ok", (req, res) => res.send("ok\n"));

export default app;
