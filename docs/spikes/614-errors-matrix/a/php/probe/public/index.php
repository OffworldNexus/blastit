<?php
// probe: which process-related functions and extensions the libphp view actually has
header('Content-Type: text/plain');
foreach (['shell_exec', 'exec', 'system', 'passthru', 'proc_open', 'popen', 'posix_kill', 'getmypid', 'fsockopen', 'pcntl_fork'] as $f) {
    echo str_pad($f, 14), ' ', function_exists($f) ? 'yes' : 'no', "\n";
}
echo 'extensions: ', implode(',', get_loaded_extensions()), "\n";
echo 'ffi.enable=', ini_get('ffi.enable'), ' open_basedir=', var_export(ini_get('open_basedir'), true), "\n";
