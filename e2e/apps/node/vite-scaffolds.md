# Vite scaffolds (`vite-<template>`)

Each directory is the official `create-vite` output, copied as generated (sources, `index.html`, `public/`, `package.json`, dotfiles), plus `package-lock.json`. No `node_modules`, and no hand edits to scaffold sources.

Regenerate in an empty scratch directory, for each template `t` in `vanilla vanilla-ts react react-ts vue svelte`:

    npm_config_yes=true npm create vite@latest vite-<t> -- --template <t> --no-interactive
    (cd vite-<t> && npm install --package-lock-only --no-audit --no-fund)

Generated with create-vite 9.4.0 (npm 12.2.3, Node v26.14.0). The locks pin vite 8.4.1 (range `^8.4.0`), react 19.3.1 with @vitejs/plugin-react 6.3.1, vue 3.5.47 with @vitejs/plugin-vue 6.1.1, and svelte 5.60.2 with @sveltejs/vite-plugin-svelte 7.3.3 (lockfileVersion 3).

Used by `crates/blastit/tests/e2e_node_vite.rs`.

## SvelteKit scaffold (`sveltekit-scaffold/`)

The official `sv` minimal template (`--template minimal --types ts --no-add-ons`) with the `adapter-node` add-on (`sveltekit-adapter=adapter:node`), copied as generated (sources, `src/`, `static/`, `tsconfig.json`, `vite.config.ts`, `.vscode/`, dotfiles such as `.npmrc` and `.gitignore`, `README.md`), plus `package-lock.json`. No `node_modules` and no `.svelte-kit`. `npm run build` writes `build/handler.js`, the production shape the SvelteKit prod leg boots. `e2e_node_hmr_frameworks.rs` copies it into a project, installs it with `npm ci`, and boots it under `blastit dev` with the two-line Blastfile `view site "/*" {` and `}`. `e2e_node_dev.rs` boots the same scaffold with its overlay and a Blastfile whose view takes a raw body (`body raw unvalidated`), since its legs post bodies.

Its page is `src/routes/+page.svelte`, which renders "Welcome to SvelteKit". The adapter add-on is why the scaffold builds a handler; `sv`'s default `adapter-auto` writes no `build/handler.js`.

Regenerate in an empty scratch directory. The project directory is named `app` so that `package.json` keeps its `"name": "app"`:

    npm_config_yes=true npx --yes sv@1.7.1 create app --template minimal --types ts --no-add-ons --no-install --no-dir-check
    (cd app && npx --yes sv@1.7.1 add sveltekit-adapter=adapter:node --no-install --no-git-check)
    (cd app && npm install --package-lock-only --no-audit --no-fund)

Then copy the result to `e2e/apps/node/sveltekit-scaffold/` (without `node_modules` or `.svelte-kit`). The lock step runs the `prepare` script, which prints `svelte-kit: not found` and carries on; it installs nothing. Check that the lock names only the registry: `grep '"resolved"' package-lock.json | grep -vc 'https://registry.npmjs.org/'` must print `0`.

Generated with sv 1.7.1 (npm 12.2.3, Node v26.14.0). The lock pins @sveltejs/kit 3.5.0, @sveltejs/adapter-node 6.0.6, vite 8.4.1, svelte 5.60.2, @sveltejs/vite-plugin-svelte 7.3.3, @types/node 26.6.11 and typescript 6.0.3 (lockfileVersion 3).

### The SvelteKit overlay (`sveltekit/`)

`e2e/apps/node/sveltekit/` holds only the routes and modules the SvelteKit legs need: `src/routes/{hello,pid,cwd,echo,big,env,form,hot,hot-page}` and `src/lib/{Hot.svelte,hot.js}`. It has no `package.json`, lock, config, `Blastfile` or `app.html`. The legs copy the scaffold, install its lock with `npm ci`, copy the overlay over it, and write the Blastfile they boot (`crates/blastit/tests/common/node_app.rs`). The uid-0 leg `a_root_boot_serves_a_sveltekit_adapter_node_app_on_get_and_post` (`crates/blastit/tests/e2e_vite_production.rs`) builds the same two layers in the same order, then boots the built `build/handler.js` as root under `entrypoint vite`. The overlay is never a second package. Its imports use `#lib/…`, the scaffold's own import map: SvelteKit 3.5 has no `$lib` alias.

## React Router scaffold (`react-router-scaffold/`)

The `create-react-router@8.5.3` default template, copied as generated (no hand edits), plus `package-lock.json`. No `node_modules`. `e2e_node_dev.rs` and `e2e_node_hmr_frameworks.rs` copy it into a project and install it with `npm ci`; the fixture `e2e/apps/node/react-router/` overlays its routes, `Blastfile` and handler on top.

Regenerate in an empty scratch directory:

    npx --yes create-react-router@8.5.3 react-router-scaffold --yes --no-install --no-git-init --no-agent-skills --package-manager npm
    (cd react-router-scaffold && npm install --package-lock-only --allow-remote=all --no-audit --no-fund)

npm 12 (default `allow-remote=none`) refuses the lock step for `@tailwindcss/oxide-wasm32-wasi`, a registry tarball of a package with `bundleDependencies` (`EALLOWREMOTE`), so the command opts in for that one run. Check that the lock still names only the registry: `grep '"resolved"' package-lock.json | grep -vc 'https://registry.npmjs.org/'` must print `0`.

Generated with create-react-router 8.5.3 (npm 12.2.3, Node v26.14.0): react-router 8.5.3, vite 8, tailwindcss 4.
