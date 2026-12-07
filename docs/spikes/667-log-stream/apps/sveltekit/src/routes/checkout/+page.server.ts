function priceOf(cart: Record<string, number>) {
	if (!('price' in cart)) {
		throw new Error('price is missing', { cause: new TypeError('cart has no price') });
	}
	return cart.price;
}

export function load() {
	return { price: priceOf({}) };
}
