# Release layout

```console
stat -c '%U %a %n' /srv/app/current /srv/app/releases/*   # the link and each release, now
find /srv/app/releases ! -user root                        # every entry a deploy user still owns
blastit check                                              # the Blastfile still checks, zero sudo
```

A production boot judges every symbolic link on a path it hands a worker by the link's own owner,
as well as by the file it names. A `current` link that a deploy user created is therefore refused
before a listener binds. This page is the release layout that passes, for a host or a PaaS deploy
whose build runs as a non-root user.

!!! warning
    A symbolic link owned by a uid other than root or init's own is refused in production: the
    boot names the link and its owner, and does not bind. Hand the link to root, or to init's uid
    in a rootless deploy, rather than building the layout around the deploy user's ownership.

## The layout

```mermaid
flowchart TB
    cur["/srv/app/current · symbolic link · owner root"]
    rel["/srv/app/releases/N · no group or other write"]
    files["Blastfile and public/index.php · root:root · no group or other write"]
    cur -- "names" --> rel
    rel --> files
```

Each part must hold, or the boot refuses the path:

| Path | Owner | Mode |
|---|---|---|
| `current` (the link to `releases/N`) | `root`, set with `chown -h` | a link's own mode is not judged |
| `releases/N` | mode only | no group or other write bit |
| `Blastfile` and the files a route reads | `root` | no group or other write bit |
| every real directory above the link and above the release | mode only | not group- or other-writable |

## Deploy a release

The build runs as the deploy user; the ownership steps need root. A `ln -sfn` run as root creates
the link already owned by root, so the last `chown -h` only confirms it.

```console
# as the deploy user: build the release in its own directory
mkdir -p /srv/app/releases/N && cd /srv/app/releases/N && <your build>

# as root: hand the release to root and remove group and other write
chown -R root:root /srv/app/releases/N
chmod -R go-w /srv/app/releases/N

# as root: point current at the release, and make the link root's
ln -sfn /srv/app/releases/N /srv/app/current
chown -h root /srv/app/current
```

Run the first block's `stat` again afterwards: the link reads `root`, and the `find` line lists
nothing under the release.

## What the refusal says

A link owned by another uid stops the boot. For a `Blastfile` in `/srv/app/current`, the Python
WSGI gate's sentence reads:

> the manifest directory (/srv/app/current) could be replaced by another uid: the symbolic link /srv/app/current is owned by uid 1000, and only root or init's uid (0) may own it. chown it to root (or to init's uid, 0), remove the group and other write bits (chmod 0644 for a file, 0755 for a directory), do the same to every directory above it and to every symbolic link on its path (`chown -h` for a link, which has no mode)

Run `chown -h root <link>` as root for each link it names. A directory that is group- or
other-writable on the way to the path refuses the boot too, even when the link is root's:
`chmod go-w` it.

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
