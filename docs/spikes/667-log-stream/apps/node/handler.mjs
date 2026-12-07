// Raw Node handler: what console.* and a thrown error look like under blastit dev.
function priceOf(cart) {
  try {
    if (!("price" in cart)) throw new TypeError("cart has no price");
    return cart.price;
  } catch (err) {
    throw new Error("price is missing", { cause: err });
  }
}

export function handler(req, res) {
  const path = new URL(req.url, "http://x").pathname;
  res.setHeader("content-type", "text/plain");
  if (path === "/products") {
    console.log("listing 3 products");
    console.info("served 3 products");
  } else if (path === "/cart") {
    console.warn("price missing for sku 1042, using 0");
  } else if (path === "/logged") {
    try {
      priceOf({});
    } catch (err) {
      console.error(err);
      res.statusCode = 500;
      res.end("checkout failed\n");
      return;
    }
  } else if (path === "/checkout") {
    priceOf({});
  }
  res.end("ok\n");
}
