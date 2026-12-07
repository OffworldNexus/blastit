<?php
// One front controller; every case is a path. Secrets are fake markers for leak checks.
$path = parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH);

switch ($path) {
    case '/ok':
        header('Content-Type: text/plain');
        echo "ok\n";
        return;
    case '/sync-throw':
        throw new RuntimeException('uncaught boom SECRET-XYZ-123 in /sync-throw');
    case '/undef-fn':
        undefined_function_xyz(); // Error: Call to undefined function
        return;
    case '/memory':
        ini_set('memory_limit', '32M');
        $a = str_repeat('x', 64 * 1024 * 1024); // fatal: Allowed memory size exhausted
        echo strlen($a);
        return;
    case '/warn-undef-var':
        echo "before\n";
        echo $nope_xyz; // Warning: Undefined variable
        echo "after\n";
        return;
    case '/notice-undef-key':
        $arr = [];
        echo $arr['missing_key']; // Warning: Undefined array key
        echo "\n";
        return;
    case '/deprecated':
        echo strlen(null); // Deprecated: Passing null to parameter
        echo "\n";
        return;
    case '/logged':
        error_log('handled failure logged by the app SECRET-XYZ-123');
        http_response_code(500);
        header('Content-Type: text/plain');
        echo "handled by app\n";
        return;
    case '/caught':
        try {
            throw new LogicException('caught SECRET-XYZ-123');
        } catch (LogicException $e) {
            error_log('caught: ' . $e->getMessage());
            http_response_code(500);
            echo "caught by app\n";
        }
        return;
    case '/segv':
        posix_kill(getmypid(), 11); // SIGSEGV on the view process itself
        echo "survived\n";
        return;
    case '/exit1':
        exit(1);
    case '/after-headers':
        header('Content-Type: text/plain');
        echo "part1\n";
        flush();
        usleep(300000);
        throw new RuntimeException('after headers boom SECRET-XYZ-123');
    case '/hang':
        sleep(100000);
        return;
    case '/net':
        $fp = @fsockopen('192.0.2.1', 9, $errno, $errstr, 3);
        echo $fp ? "connected\n" : "refused: $errstr\n";
        return;
    default:
        http_response_code(404);
        echo "no route\n";
}
