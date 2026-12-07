<?php
// Monolog's StreamHandler to stderr, as a Symfony or Laravel app does in dev.
require __DIR__ . '/../vendor/autoload.php';

use Monolog\Handler\StreamHandler;
use Monolog\Level;
use Monolog\Logger;

$log = new Logger('shop');
$log->pushHandler(new StreamHandler('php://stderr', Level::Debug));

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
    $log->info('served products', ['count' => 3]);
    echo "ok\n";
} elseif ($path === '/cart') {
    $log->warning('price missing, using 0', ['sku' => 1042]);
    echo "ok\n";
} elseif ($path === '/checkout') {
    try {
        echo price_of([]);
    } catch (RuntimeException $e) {
        $log->error('checkout failed', ['exception' => $e]);
        http_response_code(500);
        echo "checkout failed\n";
    }
} else {
    echo "ok\n";
}
