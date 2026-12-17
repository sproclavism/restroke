# The restroke AUR package

The [AUR package](https://aur.archlinux.org/packages/restroke) builds
restroke from a release's source. It's published automatically: pushing a
release tag runs the release workflow, which then runs
[`aur.yml`](../../.github/workflows/aur.yml). That workflow:

1. fills in `pkgver` and the sha256 checksum of the release's source tarball
   (`prepare.sh`), and generates `.SRCINFO`
2. builds and tests the package on Arch (`makepkg`, which runs `cargo test`)
3. pushes `PKGBUILD` and `.SRCINFO` to the AUR

Files here:

- `PKGBUILD`: a template. `pkgver`, `pkgrel` and `sha256sums` are filled
  in per release; edit everything else here.
- `prepare.sh <version> <dir> [pkgrel]`: writes the finished `PKGBUILD` and
  `.SRCINFO` for a release into `<dir>`. Used by CI and for local testing.

The AUR has its own git repository per package
(`ssh://aur@aur.archlinux.org/restroke.git`). It contains only these two
generated files and is updated by CI, so you never edit it by hand.

## One-time setup

### 1. AUR account

Register at <https://aur.archlinux.org/register>.

### 2. SSH keys

You need two keys: a **CI key** (no passphrase, used only by GitHub Actions)
and optionally a **personal key** (with a passphrase) for pushing to the AUR
yourself. Both use `mldsa44-ed25519`, a hybrid of ML-DSA-44 (lattice-based,
post-quantum) and Ed25519. A login stays secure as long as either one is
unbroken. The AUR supports this key type, and needs OpenSSH 10.x.

```sh
ssh-keygen -t mldsa44-ed25519 -N '' -C "restroke AUR CI" -f ~/.ssh/aur-ci   # CI key
ssh-keygen -t mldsa44-ed25519 -C "aur" -f ~/.ssh/aur                        # personal key
```

### 3. Register the public keys on the AUR

*My Account → SSH Public Key*: paste the contents of `~/.ssh/aur-ci.pub` and
`~/.ssh/aur.pub`, **one key per line**, then save with your password.

### 4. Give the CI key to GitHub

On GitHub: *restroke → Settings → Secrets and variables → Actions → New
repository secret*

- Name: `AUR_SSH_PRIVATE_KEY`
- Value: the full contents of `~/.ssh/aur-ci` (the private key, including the
  `-----BEGIN`/`-----END` lines)

Or with the GitHub CLI: `gh secret set AUR_SSH_PRIVATE_KEY < ~/.ssh/aur-ci`.

After that you may delete `~/.ssh/aur-ci` locally. If it's ever leaked, remove
its line from your AUR account and generate a new one.

### 5. Personal key in `~/.ssh/config` (optional)

```
Host aur.archlinux.org
    IdentityFile ~/.ssh/aur
    User aur
```

Check that it works with `ssh aur@aur.archlinux.org help`. The first time,
compare the host key fingerprint with those on the
[AUR home page](https://aur.archlinux.org/) (bottom of the page).

## Releasing

Nothing extra: follow the release steps in the main README (bump `version`
in `Cargo.toml`, update `CHANGELOG.md`, commit, `git tag vX.Y.Z && git push
origin vX.Y.Z`). After the GitHub release, the `aur` job publishes the
package. The first run also creates the AUR package page.

Users then get the update through `yay -Syu` / `paru`.

### Testing a release locally before tagging

`prepare.sh` needs the tag to exist on GitHub (it downloads the tarball).
To test the PKGBUILD against an existing release:

```sh
packaging/aur/prepare.sh 0.1.1 /tmp/restroke-aur
cd /tmp/restroke-aur && makepkg -si      # build, test and install
namcap PKGBUILD restroke-*.pkg.tar.zst   # optional lint (pacman -S namcap)
```

### Fixing the packaging without a new release

Change `PKGBUILD` here, commit and push to `main`, then run the workflow by
hand: *Actions → AUR → Run workflow* with the current version (e.g. `0.1.1`).
If the PKGBUILD differs from the one on the AUR, `pkgrel` is increased (e.g.
`0.1.1-1` → `0.1.1-2`), so users get the fix. If nothing changed, it does
nothing. It refuses to publish a version older than the one on the AUR.

### If the AUR job fails

The GitHub release is already out at that point; only the AUR is behind.
Check the job log. Typical causes are a build or test failure on Arch, or a
missing or wrong `AUR_SSH_PRIVATE_KEY`. Fix it, then re-run the job or run
the workflow by hand as above.

## Good to know

- **Watch the package page.** Users comment there and can flag the package
  as out of date. Enable notifications on the page to get emails.
- **What's installed:** `/usr/bin/restroke` and `restroke-gui`, udev rules
  for mice, touchpads and uinput in `/usr/lib/udev/rules.d/` (pacman reloads
  udev itself), the desktop entry, the icon and the docs. With the package,
  autostart is `exec-once = restroke run` (not `~/.cargo/bin/...`). If
  `restroke doctor` reports missing permissions right after installing, log
  out and back in.
- **The AUR host keys** are pinned in `aur.yml`. If the AUR ever changes
  them, the push fails with a host key error. Update them from the
  fingerprints on the AUR home page.
- References: [AUR submission guidelines](https://wiki.archlinux.org/title/AUR_submission_guidelines),
  [Rust package guidelines](https://wiki.archlinux.org/title/Rust_package_guidelines),
  [PKGBUILD](https://wiki.archlinux.org/title/PKGBUILD).
