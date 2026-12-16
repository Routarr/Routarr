---
paths:
  - ".github/**"
  - "scripts/**"
  - ".devcontainer/**"
  - "Dockerfile"
  - "docker-compose*.yml"
  - ".dockerignore"
  - ".hadolint.yaml"
  - "**/*.sh"
  - "README.md"
---
# CI, scripts, Docker and the dev container

## Workflows

- Pin every `uses:` to a full commit SHA with its tag in a trailing comment (`@<sha> # v7.0.1`).
  A tag can be moved, and `release.yml` holds `packages: write`. The repository settings refuse
  an unpinned action and any action outside GitHub's, `docker/*`, `Swatinem/rust-cache` and
  `taiki-e/install-action`: a new third-party action is allowed there by the owner first.
- Every checkout sets `persist-credentials: false` (`gh` takes `GH_TOKEN`), and `release.yml`
  grants nothing at the top (`permissions: {}`), each job naming what it needs.
- The seven workflows are split on purpose, each header saying why: `ci.yml` cancels a superseded
  run, `docker.yml` queues so a started image build finishes, `release.yml` publishes `X.Y.Z`
  and attaches the packages on a `v*` tag, and moves `latest` and `X.Y`
  (`scripts/release-tags.py`) and rebuilds the apt and dnf repositories on Pages
  (`scripts/repository-releases.py`) when it is published, `site.yml` builds the site from the
  latest release's tag and deploys it from the `production` environment (secrets
  `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`, and `PACKAGES_GPG_KEY` with
  `PACKAGES_GPG_PASSPHRASE` for the packages, the `APPLE_*` Developer ID identities and notary
  key for the macOS package), comparing production with it every week, `mutants.yml` runs
  cargo-mutants every Saturday, `live-arrs.yml` drives a real Radarr and Sonarr every Wednesday,
  and `advisories.yml` audits the three lockfiles every Tuesday. None of the last three gates
  anything.
- `ci.yml` and `docker.yml` run on `release/**` pushes too: the release guard takes a tag on main
  or, for a patch while main holds the next minor, on its `release/X.Y` branch.
- Every job runs on `ubuntu-24.04` or `ubuntu-24.04-arm`, one Ubuntu release, or on
  `windows-2025` or `macos-15`, which `check-versions.py` holds. A cache is written from main
  alone and read by every branch: the repository holds 10 GB, and one a pull request writes only
  evicts main's.
- In `ci.yml`, `changes` gates every job except `repository`, and those two are the only
  unfiltered jobs. A check that must see every commit goes in one of them, as
  `scripts/check-versions.py` does in `changes`: a commit touching only a Dockerfile or
  `.devcontainer/` matches no filter.
- Which areas a commit wakes is `scripts/changed-areas.sh`, which a dry run calls from a clone
  (`bash scripts/changed-areas.sh BASE HEAD`). A push is compared with the last commit of its
  branch whose run succeeded, so a failed or cancelled run leaves its areas to the next one.
  `docker.yml` reads its `image` and `devcontainer` lines in a `changes` job of its own. No
  workflow takes a `paths` filter: a check it skips never reports, and a required one then
  blocks every pull request.

## Docker image

- A file the root `Dockerfile` copies from outside `backend/` and `frontend/`, as it copies
  `LICENSE`, goes into the `image` pattern of `scripts/changed-areas.sh`. Otherwise a change to
  it is first built by `release.yml`. `.dockerignore` lets in only what a Dockerfile copies, so
  a new `COPY` needs its `!` line there (`scripts/tests/test_ignored.py`).
- The first-run command, `docker exec routarr cat /config/routarr.api_key`, depends on
  `container_name` in `docker-compose.yml` and on `ROUTARR_DB_PATH`, set in the `Dockerfile`
  and again in `docker-compose.yml`. `scripts/smoke-image.sh` runs the copy in
  `ApiKeyGate.svelte` against the image and holds it to `docker-compose.yml`, and
  `site/check.mjs` holds the copies in `README.md`, `site/src/llms.txt` and
  `site/src/components/sections/Start.astro` to it.
- `docker.yml` runs `scripts/smoke-image.sh` again under gVisor, installed by
  `scripts/install-runtime.sh` at a pinned version and checksum, and `release.yml` runs it on
  both architectures before pushing. A check added to the smoke test has to hold in all three.
- The deb, the rpm and the tarball are built from an image's `/app` (`scripts/build-packages.sh`,
  `packaging/linux/`), so they ship its binary. `docker.yml`'s `packages` job installs the deb
  under the runner's systemd and the rpm in Fedora (`scripts/smoke-package.sh`), which runs
  `PACKAGE_KEY_COMMAND` of `ApiKeyGate.svelte` as `smoke-image.sh` runs `READ_KEY_COMMAND`. The
  paths there (`/usr/bin/routarr`, `/etc/routarr/routarr.env`, `/var/lib/routarr`) are also
  constants of `backend/src/config.rs` and `db.rs`.
- The MSI and the Windows zip are built from source on a Windows runner (`windows-installer` in
  `ci.yml`, `scripts/build-windows.py`, `packaging/windows/`, the `windows` area), and
  `scripts/smoke-windows.py` installs them, runs `WINDOWS_KEY_COMMAND` and removes them. The SID
  `routarr.wxs` opens the data folder to derives from the service's name in `service.rs`
  (`scripts/tests/test_build_windows.py`), and the installed paths are those of `config.rs`.
- The macOS package is built the same way on a macOS runner (`macos-installer`,
  `scripts/build-macos.py`, `packaging/macos/`, the `macos` area), one binary of both slices
  joined by `lipo`. `scripts/smoke-macos.py` installs it, runs `MACOS_KEY_COMMAND` and removes
  it. `scripts/tests/test_build_macos.py` holds the plist, the settings and the floor of
  `distribution.xml` to `config.rs`, `install.rs` and `backend/.cargo/config.toml`.
- No release build restores a cache: anything that runs on main can write the one `docker.yml`
  keeps, and `release.yml` signs what it builds. Every `setup-buildx-action` names BuildKit by
  digest (`driver-opts`), and `check-versions.py` holds the copies equal.
- The image serves `third-party-notices.txt`: `cargo about` (`backend/about.toml`) lists the
  crates, Vite (`build.license`) the bundled packages, and the runtime stage the Alpine packages
  from apk's database. A licence a new dependency brings goes into `backend/deny.toml` and
  `about.toml` together, which `scripts/check-licences.py` holds.

## The repository job and the dev container

- The dev container has no Docker: the image build and `scripts/smoke-image.sh` run only in CI.
  It installs the other tools CI runs (shellcheck, hadolint, actionlint, gitleaks, cargo-deny,
  cargo-llvm-cov, oasdiff, ruff) at the versions `ci.yml` pins, cargo-mutants at `mutants.yml`'s
  and `cargo about` at the root `Dockerfile`'s, which `check-versions.py` holds in step, so bump
  a tool in both files. Run `bash scripts/check.sh repository` before pushing a script, a
  workflow, a Dockerfile or a contract change.
- `scripts/check.py` runs the `run:` steps of `ci.yml` themselves, mapped to areas by job
  (`AREAS`): a new job needs its line there, or in `CI_ONLY_JOBS` when it runs on Windows or
  macOS, and a step only CI can take (an install, a filter) its start in `CI_ONLY_STEPS`.
  `scripts/tests/test_check.py` fails on either missing.
- On a pull request the repository job holds every commit subject and the title to the rules of
  `CONTRIBUTING.md` (`scripts/check-commits.py`). Dependabot's are left out.
- gitleaks scans every commit and no `.gitleaksignore` exists: a secret-shaped literal, a
  realistic fake key in a test included, fails the job even after a later commit deletes it.
- `docker.yml` builds `.devcontainer/Dockerfile` on amd64 and arm64 when its `devcontainer` line
  wakes, so a wrong sum for either architecture fails there, under the one name `Dev container`.
  It builds with the root `.dockerignore`, which excludes `.devcontainer/`, so it cannot `COPY` a
  file from its own directory.

## Toolchain and versions

- A script that builds or runs the binary does `(cd "$ROOT/backend" && cargo build ...)` and finds
  it under `${CARGO_TARGET_DIR:-$ROOT/backend/target}`. rustup reads `rust-toolchain.toml` from the
  working directory, so `--manifest-path` from elsewhere compiles with the default toolchain, and
  `CARGO_TARGET_DIR` is `/ramdisk/cargo-target` in the dev container but unset in CI.
- No workflow installs or pins a Rust toolchain: rustup reads `backend/rust-toolchain.toml`.
- A Rust, Node, Playwright or Routarr version is written in several files.
  `python3 scripts/check-versions.py` names every copy a bump left behind.
