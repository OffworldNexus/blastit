# Vite scaffolds (`vite-<template>`)

Each directory is the official `create-vite` output, copied as generated (sources, `index.html`, `public/`, `package.json`, dotfiles), plus `package-lock.json`. No `node_modules`, and no hand edits to scaffold sources.

Regenerate in an empty scratch directory, for each template `t` in `vanilla vanilla-ts react react-ts vue svelte`:

    npm_config_yes=true npm create vite@latest vite-<t> -- --template <t> --no-interactive
    (cd vite-<t> && npm install --package-lock-only --no-audit --no-fund)

Generated with create-vite 9.4.0 (npm 12.2.3, Node v26.14.0). The locks pin vite 8.4.1 (range `^8.4.0`), react 19.3.1 with @vitejs/plugin-react 6.3.1, vue 3.5.47 with @vitejs/plugin-vue 6.1.1, and svelte 5.60.2 with @sveltejs/vite-plugin-svelte 7.3.3 (lockfileVersion 3).

Used by `crates/blastit/tests/e2e_node_vite.rs`.

## React Router scaffold (`react-router-scaffold/`)

The `create-react-router@8.5.3` default template, copied as generated (no hand edits), plus `package-lock.json`. No `node_modules`. `e2e_node_dev.rs` and `e2e_node_hmr_frameworks.rs` copy it into a project and install it with `npm ci`; the fixture `e2e/apps/node/react-router/` overlays its routes, `Blastfile` and handler on top.

Regenerate in an empty scratch directory:

    npx --yes create-react-router@8.5.3 react-router-scaffold --yes --no-install --no-git-init --no-agent-skills --package-manager npm
    (cd react-router-scaffold && npm install --package-lock-only --allow-remote=all --no-audit --no-fund)

npm 12 (default `allow-remote=none`) refuses the lock step for `@tailwindcss/oxide-wasm32-wasi`, a registry tarball of a package with `bundleDependencies` (`EALLOWREMOTE`), so the command opts in for that one run. Check that the lock still names only the registry: `grep '"resolved"' package-lock.json | grep -vc 'https://registry.npmjs.org/'` must print `0`.

Generated with create-react-router 8.5.3 (npm 12.2.3, Node v26.14.0): react-router 8.5.3, vite 8, tailwindcss 4.
