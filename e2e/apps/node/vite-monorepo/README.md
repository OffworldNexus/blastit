# vite-monorepo

An npm workspaces monorepo for `blastit dev` (`#578`). It is hand-made, not `create-vite`
output: the root `package.json` declares `"workspaces": ["apps/*"]`, and its one member is
`apps/web`, a Vite client app with `dayjs` as a dependency.

- Run `npm ci` at the root. `vite` and `dayjs` hoist to the root `node_modules`, so the
  member uses the install above it.
- `apps/web` holds the `Blastfile` and `vite.config.ts`. `blastit dev` runs from that folder
  and serves it through the hoisted Vite, which sits one folder above the Blastfile.

```sh
npm ci
cd apps/web
blastit dev
```
