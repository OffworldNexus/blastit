# Release layout

```console
stat -c '%U %a %n' /srv/app/current /srv/app/releases/*   # the link and each release, now
find /srv/app/releases ! -user root                        # every entry a deploy user still owns
blastit check                                              # the Blastfile still checks, zero sudo
```

A production boot judges every symbolic link and every folder on a path it hands a worker by the
owner, as well as the file the path names. A `current` link that a deploy user created is therefore
refused before a listener binds. This page is the release layout that passes, for a host or a PaaS
deploy whose build runs as a non-root user.

!!! warning
    A symbolic link or folder owned by a uid other than root or init's own is refused in production:
    the boot names the path and its owner, and does not bind. Hand it to root, or to init's uid in a
    rootless deploy, rather than building the layout around the deploy user's ownership.

## The layout

```mermaid
flowchart TB
    cur["/srv/app/current · symbolic link · owner root"]
    rel["/srv/app/releases/N · folder · owner root"]
    files["Blastfile and public/index.php · root:root · no group or other write"]
    cur -- "names" --> rel
    rel --> files
```

Each part must hold, or the boot refuses the path:

| Path | Owner | Mode |
|---|---|---|
| `current` (the link to `releases/N`) | `root`, set with `chown -h` | a link's own mode is not judged |
| `releases/N` | `root` | no group or other write bit |
| `Blastfile` and the files a route reads | `root` | no group or other write bit |
| every folder above the link and above the release, `/srv/app` included | `root` | no group or other write bit |
| `node` for a Node view (the file it resolves to, in `/usr/local/bin` or `/usr/bin`) | `root` | `0755`, or `0775` with root's group; no other-write, no non-root group write, no access ACL |
| the Node shim `libblastit_node-<arch>-<libc>.node`, and the entry | `root` | no group or other write bit |

## Deploy a release

The build runs as the deploy user; the ownership steps need root. A `ln -sfn` run as root creates
the link already owned by root, so the last `chown -h` only confirms it.

```console
# as the deploy user: build the release in its own folder
mkdir -p /srv/app/releases/N && cd /srv/app/releases/N && <your build>

# as root: hand the release to root and remove group and other write
chown -R root:root /srv/app/releases/N
chmod -R go-w /srv/app/releases/N

# as root: the folders above the release, named by the refusal if they are not root's
chown root /srv/app /srv/app/releases

# as root: point current at the release, and make the link root's
ln -sfn /srv/app/releases/N /srv/app/current
chown -h root /srv/app/current
```

Run the first block's `stat` again afterwards: the link reads `root`, and the `find` line lists
nothing under the release.

## What the refusal says

A link owned by another uid stops the boot. For a `Blastfile` in `/srv/app/current`, the Python
WSGI gate's sentence reads:

> the manifest directory (/srv/app/current) could be replaced by another uid: /srv/app/current is a symbolic link owned by uid 1000; only root or init's uid (0) may own it. Fix: chown -h root /srv/app/current.

The refusal prints the exact command for the path it names: run `chown -h root <link>` for a link,
and `chown root <folder>` for a folder. A folder or link that is group- or other-writable also
refuses the boot, even when its owner is root: `chmod go-w` it.

## A Node view { #node-view }

A Node view pins `node`, the shim and the entry, and every folder and link on their paths, to the
owner rule above. The bootstrap is sealed in memory and has no path, so there is nothing to judge
for it.

The `node` binary also has its own write rule. `0755` is admitted, and so is `0775` when its group
is root's (gid `0`). Any other-write bit, a write by a non-root group, or an access ACL is refused.
A `node` that is a symbolic link, as `update-alternatives` makes `/usr/bin/node`, is followed to the
file it names, and each link on the way is judged by its own owner. A refusal that reaches the file
through a link says so:

```text
the node binary (/opt/node/bin/node, reached via /usr/local/bin/node) is other-writable (mode 777, owned by uid 0). Fix: chmod go-w /opt/node/bin/node.
```

## Static roots, rootless and containers

- A `static` root is not judged for owner or mode: the responder only has to read it. A symbolic
  link on the root path itself is followed, so `root "current/public"` works. A symbolic link below
  the root is refused (`404`).
- In a rootless deployment the owner that passes is init's own uid, in place of root.
- In a container image, the root steps are `RUN` lines placed before any `USER` line.
- A platform that gives the build no root step cannot make this layout, and the boot refuses the
  link it leaves.

## Where next

- [Anywhere else](anything-else.md): every lever, plus Docker, systemd and Kubernetes.
- [Deployments](index.md): the choices a deploy makes before the layout.
- [Troubleshooting](../troubleshooting.md): the refusal as a symptom row.
- [Node views and ownership rules](../frameworks/node/security.md): the `node` write rule and each refusal.
