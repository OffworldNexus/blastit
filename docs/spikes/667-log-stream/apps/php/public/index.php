<?php
// Plain PHP: error_log, a warning, a deprecation, and an uncaught chained exception.
function price_of(array $cart): int
{
    try {
        if (!array_key_exists('price', $cart)) {
            throw new OutOfBoundsException('cart has no price');
        }
        return $cart['price'];
    } catch (OutOfBoundsException $e) {
        throw new RuntimeException('price is missing', 0, $e);
    }
}

$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
header('Content-Type: text/plain');
if ($path === '/products') {
    error_log('served 3 products');
    echo "ok\n";
} elseif ($path === '/cart') {
    $sku = $undefined_sku ?? null;
    echo $missing_variable;
    error_log('price missing for sku 1042, using 0');
    echo "ok\n";
} elseif ($path === '/checkout') {
    echo price_of([]);
} else {
    echo "ok\n";
}
