#!/bin/sh
# The body of the #554 measurements, run by `make load-rig` on its droplet (as root, in
# the unpacked tree): Node, the debug build and the Node shim, then
#   bench (default)  tools/bench_vite_startup.py at 0 and 16 `yes` burners, release and debug
#   e2e              the e2e_node_prod React Router leg at 0, 16 and 48 `yes` burners
# Results land in target/load-rig-results/ and come back with the log.
set -eu
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd /root/src

tarball=$(curl -fsSL https://nodejs.org/dist/latest-v24.x/SHASUMS256.txt | grep -o 'node-v[0-9.]*-linux-x64.tar.xz' | head -1)
curl -fsSL "https://nodejs.org/dist/latest-v24.x/$tarball" -o /root/node.tar.xz
mkdir -p /opt/node && tar -xJf /root/node.tar.xz -C /opt/node --strip-components=1 --no-same-owner
export PATH="/opt/node/bin:$PATH"
node --version
npm --version
nproc
uptime

cargo build --locked -p blastit
mkdir -p target/node-shim
cargo build --locked --manifest-path crates/blastit-node-shim/Cargo.toml --features node --target-dir target/node-shim/cargo
install -m 0644 target/node-shim/cargo/debug/libblastit_node_shim.so target/node-shim/libblastit_node-x86_64-gnu.node

if [ "${1:-bench}" = e2e ]; then
    export BLASTIT_NODE=/opt/node/bin/node
    test_name=react_router_answers_get_root_with_200
    run_leg() { # $1 = label
        start=$(date +%s)
        status=0
        cargo test --locked -p blastit --test e2e_node_prod "$test_name" > /root/leg.log 2>&1 || status=$?
        tail -25 /root/leg.log
        echo "LEG $1 exit=$status seconds=$(( $(date +%s) - start )) loadavg=$(cut -d' ' -f1 /proc/loadavg)"
    }
    run_leg warmup-no-load
    run_leg no-load
    burners=""
    trap 'kill $burners 2>/dev/null || true' EXIT
    for count in 16 48; do
        i=0
        while [ "$i" -lt "$count" ]; do yes > /dev/null & burners="$burners $!"; i=$((i + 1)); done
        sleep 5
        for n in 1 2 3; do run_leg "burners-$count-run-$n"; done
        kill $burners 2>/dev/null || true
        burners=""
    done
    mkdir -p target/load-rig-results
    cp -r target/tmp/node-boots target/load-rig-results/ 2>/dev/null || true
    exit 0
fi

mkdir -p target/load-rig-results/debug
uv run --no-project tools/bench_vite_startup.py --blastit target/debug/blastit --runs 1 --burners 0 \
    --apps vite-vanilla --strict --out target/load-rig-results/smoke

cargo build --release --locked -p blastit
uv run --no-project tools/bench_vite_startup.py --blastit target/release/blastit --runs 10 \
    --burners 0,16 --cache cold,warm --out target/load-rig-results/release
uv run --no-project tools/bench_vite_startup.py --blastit target/debug/blastit --runs 10 \
    --burners 0,16 --apps sveltekit-scaffold --cache cold --out target/load-rig-results/debug
