# Node views and production ownership rules

Production refuses a `node` binary, a shim, an entry or a folder that another uid could replace, and it refuses before a listener binds. Each view then runs as its own uid, so every file a view loads must be one only root, or init's uid, can change.

```mermaid
flowchart LR
    owner(["root or init's uid"]) --> node["node binary"]
    owner --> link["symbolic links on the path"]
    owner --> folder["folders on the path"]
    owner --> pinned["shim, entry and Blastfile tree"]
    other(["any other uid"]) -->|refused| node
    other -->|refused| pinned
```

## What must be owned by whom

| Path | Must be | The refusal's fix |
|---|---|---|
| `node` binary (the file it resolves to) | owned by root or init's uid; `0755`, or `0775` with root's group; no other-write, no other group's write, no access ACL | `chmod go-w`, `chmod g-w` or `setfacl -b` |
| a symbolic link on the path | owned by root or init's uid, judged by the link's own owner; any mode (a link is `777`) | `chown -h root <link>` |
| a folder on the path | owned by root or init's uid; not group- or other-writable | `chown root <folder>`, `chmod go-w <folder>` |
| the shim `libblastit_node-<arch>-<libc>.node` | owned by root or init's uid; not group- or other-writable | `chmod go-w <shim>` |
| the entry, such as `dist/server/handler.mjs` | owned by root or init's uid; not group- or other-writable | `chmod go-w <entry>` |
| the Blastfile's directory | owned by root or init's uid; not group- or other-writable | `chown root <dir>`, `chmod go-w <dir>` |

## The node binary

- A `node` is judged by the owner rule in the table above and by its write rule. `0755` is admitted, and so is `0775` when the group is root's (gid `0`), because views drop their supplementary groups.
- A symbolic link is judged by its own owner first, then by the file it names. A refusal that reaches the file through a link says `reached via`. On Debian and Ubuntu, `update-alternatives` chains such links, and each one is judged in turn.
- `blastit dev` and `blastit check` accept any `node` binary and print nothing about it. Only production enforces these rules.

These are the refusal sentences, as production prints them:

```text
the node binary (/usr/bin/node) is other-writable (mode 777, owned by uid 0). Fix: chmod go-w /usr/bin/node.
the node binary (/usr/bin/node) is writable by group 1000 (mode 775, owned by uid 0). Fix: chmod g-w /usr/bin/node.
the node binary (/usr/bin/node) has an access ACL that can grant write; run setfacl -b
the node binary (/opt/node/bin/node, reached via /usr/local/bin/node) is other-writable (mode 777, owned by uid 0). Fix: chmod go-w /opt/node/bin/node.
the node binary (/usr/bin/node) could be replaced by another uid: /usr/bin/node is a file owned by uid 1000; only root or init's uid (0) may own it. Fix: chown root /usr/bin/node.
the node binary (/usr/local/bin/node) could be replaced by another uid: /usr/local/bin/node is a symbolic link owned by uid 1000; only root or init's uid (0) may own it. Fix: chown -h root /usr/local/bin/node.
```

## The shim, the entry and the folders

Production refuses a shim or an entry that is group- or other-writable. `blastit dev` and `blastit check` do not refuse it; they print one advisory line that names every such file:

```text
node: the shim /usr/local/bin/libblastit_node-x86_64-gnu.node (mode 666) is group- or other-writable; production refuses it. Fix: chmod go-w on the file(s) named above
```

In production the shim goes through the same object rule as the node binary, so a writable shim is refused with this sentence:

```text
the node shim (/usr/local/bin/libblastit_node-x86_64-gnu.node) could be replaced by another uid: /usr/local/bin/libblastit_node-x86_64-gnu.node is group- or other-writable. Fix: chmod go-w /usr/local/bin/libblastit_node-x86_64-gnu.node.
```

A folder that is group- or other-writable is refused whatever its group is, so a folder that only root's group can write stays refused. A folder or link owned by another uid is refused with the same owner rule as a file:

```text
the tree (/srv/app) could be replaced by another uid: /srv/app is a folder owned by uid 1000; only root or init's uid (0) may own it. Fix: chown root /srv/app.
/tmp/app is group- or other-writable (a temporary folder such as /tmp is the usual one). Fix: chmod go-w /tmp/app.
```

## Pins by identity

After the checks pass, the boot records each pinned file: its device and inode, its length, its change time, its mode and its owner. It checks those again before a view starts. A file replaced after boot is refused and the view is not started:

```text
entry /srv/app/dist/server/handler.mjs was replaced after boot (its contents or metadata changed (ctime)); restart blastit so the pins are taken again
```

The other reasons are `the file is a different one (device or inode)`, `its length changed` and `its mode or owner changed`. The view runs the `node` file blastit checked, through the descriptor it opened without following a link, and it runs the shim from a sealed in-memory copy taken from that same verified descriptor.

!!! note "What a view sees"

    A view starts with a secret-free environment: the `NODE_*`, `LD_*` and `BLASTIT_*` names are dropped. A `DATABASE_URL` names the proxy socket and carries no password, and every statement the view sends is checked against its grants. Blastit serves only what the entry exports, through the route. A port your app opens itself is not a Blastit route, and a view without `egress any` cannot create an IPv4 or IPv6 socket, so `listen()` fails there. The only listener in a production tree is the http port.

## Where next

[Production](production.md) gives the boot order and the build command. [Troubleshooting](troubleshooting.md) maps every refusal sentence to its fix. [Deployments](../../deploy/index.md) covers the real uids and capabilities that these rules depend on.
