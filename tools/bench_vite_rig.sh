#!/bin/sh
# The body of the #554 measurement, run by `make load-rig` on its droplet (as root, in
# the unpacked tree): Node, the debug and release builds, then tools/bench_vite_startup.py
# at 0 and 16 `yes` burners. Results land in target/load-rig-results/ and come back.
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
mkdir -p target/load-rig-results/debug
uv run --no-project tools/bench_vite_startup.py --blastit target/debug/blastit --runs 1 --burners 0 \
    --apps vite-vanilla --strict --out target/load-rig-results/smoke

cargo build --release --locked -p blastit
uv run --no-project tools/bench_vite_startup.py --blastit target/release/blastit --runs 10 \
    --burners 0,16 --cache cold,warm --out target/load-rig-results/release
uv run --no-project tools/bench_vite_startup.py --blastit target/debug/blastit --runs 10 \
    --burners 0,16 --apps sveltekit-scaffold --cache cold --out target/load-rig-results/debug
