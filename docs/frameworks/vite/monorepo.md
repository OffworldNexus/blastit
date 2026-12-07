# Vite in a monorepo

`blastit dev` finds the Vite that an npm, pnpm, yarn or bun workspace hoists to its root, so one install serves every app in the repository. This page covers `blastit dev` only: production and `blastit check` never load Vite.

Three steps, zero `sudo`:

1. Lay out the workspace. `repo/` is the workspace root: its `package.json` declares `"workspaces": ["apps/*"]`, and it holds the lockfile and `vite`.

```text
repo/
└── apps/web/
    ├── Blastfile
    ├── vite.config.ts
    └── index.html
```

2. Install once, at the root:

```console
$ cd repo && npm install
```

3. Start the app from its folder, and open the URL it prints:

```console
$ cd apps/web && blastit dev
```

## The Blastfile

With the config named, the file is `entrypoint vite` on its own line and one view:

```text title="Blastfile"
entrypoint vite "vite.config.ts"

view site "/*" {
}
```

Without an `entrypoint` line, Vite answers every request, as [blastit dev](dev.md) describes; the bare view is in [The Blastfile for Vite](blastfile.md#without-an-entrypoint).

The config is `vite.config.ts` beside the Blastfile in both forms; the Vite install is searched above it.

## How the search works

`blastit dev` looks for `node_modules/vite` in the Blastfile's folder, then in each folder above it, nearest first. For `entrypoint vite "<config>"` the search starts in the config's folder.

The workspace root is the first folder going up that holds one of these:

- a lockfile: `package-lock.json`, `npm-shrinkwrap.json`, `pnpm-lock.yaml`, `yarn.lock`, `bun.lock` or `bun.lockb`;
- a `pnpm-workspace.yaml`;
- a `package.json` with a `workspaces` key.

The search stops at that root. A member with its own lockfile is its own root. With no root above the folder, only the Blastfile's folder is searched. An install above the Blastfile must resolve, links included, inside the root, so a link out of the workspace is not used.

```mermaid
flowchart TD
    web["apps/web"] -->|"no"| apps["apps"] -->|"no"| root["repo (root)"]
    web & apps & root -->|"yes"| run(["Vite runs"])
    root -->|"no"| stop(["refused"])
```

!!! note "Dev only, bounded at the root"

    Production and `blastit check` never load Vite. Outside the Blastfile's folder the search reads only that one Vite package, never anything above the workspace root, and a link out of the root does not count. Vite's file access is its default, the workspace root, and `.env*` stays denied.

## When no Vite is found

The boot refuses and names the folder it searched and the root it stopped at. The declared form's sentences are in [entrypoint vite refusals](troubleshooting.md#entrypoint-vite-refusals); the entry-less form's are in [Dev with Vite](troubleshooting.md#dev-with-vite). Both end with the install to run: `npm install` at the root, or in the folder the sentence names.

## Where next

- [blastit dev and hot reload](dev.md): Vite inside the view, and what a save reloads.
- [The Blastfile for Vite](blastfile.md): the three `entrypoint vite` forms.
- [Troubleshooting](troubleshooting.md): each refusal and its fix.
- [Vite & SvelteKit](index.md): the requirements and the three steps.
