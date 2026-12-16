#!/usr/bin/env python3
"""Check that a version written in several files is the same in all of them.

It holds the toolchains (Rust, Node and Playwright), the linters CI runs and the dev
container installs, `cargo about`, BuildKit, the Ubuntu release the runners start, the
coverage floors, and Routarr's own version.

rustup reads `rust-toolchain.toml`, but the two Dockerfiles have to name a base
image tag, and `Cargo.toml` states the MSRV. Each version is written in several
files, and nothing else joins them: a bump that misses one leaves an environment
behind, and the gap only shows as a build that fails in one place and passes
everywhere else.

Dependabot watches the `docker` ecosystem and moves the `FROM` line and *only*
the `FROM` line, so every one of its image bumps opens that gap. This check
turns the drift into a failure that names the files still holding the old
value.

The product version has the same shape of problem for a different reason.
`scripts/release-guard.sh` refuses a tag that does not name the version in
`Cargo.toml`, and `site/check.mjs` asserts the showcase page states it, while
the two `package.json` files carry it as well and nothing else reads them.
Without this check, a release could ship a front end announcing the version
before it.

Run from anywhere: it resolves its own paths. Exits non-zero on a mismatch.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def read(relative: str) -> str:
    return (ROOT / relative).read_text()


# The Dockerfiles pin their base images as `image:tag@digest`. The digest is what
# Docker pulls. The tag is what these patterns read, and what Dependabot tracks:
# it updates the two together. A digest alone would be invisible to Dependabot,
# which has no tag to follow, and the `docker` pull requests this script exists
# to catch would simply stop arriving. The tag cannot live in a comment beside
# the `FROM` either: Dockerfile has no trailing comments (see `from_lines_parse`).


def find(relative: str, pattern: str) -> tuple[str, str] | None:
    """The first capture of `pattern` in a file, with a label for the report."""
    match = re.search(pattern, read(relative), re.MULTILINE)
    return (relative, match.group(1)) if match else None


def from_lines_parse() -> list[str]:
    """Every `FROM` is one Docker will accept.

    Dockerfile has no trailing comments: a `#` is a comment only at the start of
    a line, and anything after the image on a `FROM` line is read as arguments.
    `FROM image@sha256:… AS stage  # tag` is therefore four or five arguments
    where Docker accepts one or three, and the build fails on its first line.

    It is checked here because this script already reads both Dockerfiles, and
    because nothing in the dev container builds them: it has no Docker daemon.
    Without this check the failure first shows in `docker.yml`, after the push.
    """
    problems: list[str] = []
    for relative in ("Dockerfile", ".devcontainer/Dockerfile"):
        for number, line in enumerate(read(relative).splitlines(), 1):
            if not line.startswith("FROM "):
                continue
            arguments = line.split()[1:]
            well_formed = len(arguments) == 1 or (
                len(arguments) == 3 and arguments[1].upper() == "AS"
            )
            if not well_formed:
                trailing = "#" in arguments
                problems.append(
                    f"{relative}:{number}: FROM must be `image` or `image AS stage`"
                    + (
                        ": this line carries a trailing comment, which Dockerfile "
                        "reads as arguments. Put the tag on the line above"
                        if trailing
                        else f", and this one has {len(arguments)} arguments"
                    )
                )
    return problems


def find_all(relative: str, pattern: str) -> list[tuple[str, str] | None]:
    """Every capture of `pattern` in a file, or one `None` when there is none."""
    values = re.findall(pattern, read(relative), re.MULTILINE)
    return [(relative, value) for value in values] or [None]


def agree(what: str, sightings: list[tuple[str, str] | None]) -> list[str]:
    """Every sighting must carry the same value. Returns the failures."""
    missing = [
        f"{what}: a pattern matched nothing: the file moved or its shape changed"
        for sighting in sightings
        if sighting is None
    ]
    found = [s for s in sightings if s is not None]
    values = {value for _, value in found}

    if missing:
        return missing
    if len(values) <= 1:
        return []

    # The report is the list of who says what: a bump that updated three files
    # out of four is read at a glance, which a "they differ" would not be.
    lines = [f"{what} is written {len(found)} times and they do not agree:"]
    lines += [f"    {value:<12} {path}" for path, value in sorted(found, key=lambda s: s[1])]
    return lines


def main() -> int:
    failures: list[str] = []

    # --- Rust ---------------------------------------------------------------
    # `rust-toolchain.toml` is what rustup reads, so it is the value the others
    # have to match. `Cargo.toml` states the MSRV as `x.y` rather than `x.y.z`,
    # which is not a disagreement but the same version stated less precisely,
    # so it is compared against the channel's own prefix.
    channel = find("backend/rust-toolchain.toml", r'^channel\s*=\s*"([\d.]+)"')
    failures += agree(
        "The Rust version",
        [
            channel,
            find("Dockerfile", r"^FROM rust:([\d.]+)-alpine@sha256:[0-9a-f]{64}"),
            find(".devcontainer/Dockerfile", r"^FROM rust:([\d.]+)@sha256:[0-9a-f]{64}"),
        ],
    )

    msrv = find("backend/Cargo.toml", r'^rust-version\s*=\s*"([\d.]+)"')
    if channel and msrv:
        wanted = ".".join(channel[1].split(".")[:2])
        if msrv[1] != wanted:
            failures.append(
                f"The MSRV in {msrv[0]} is {msrv[1]}, but the pinned toolchain is "
                f"{channel[1]}: it should read {wanted}"
            )

    # --- Node ---------------------------------------------------------------
    # Major only, everywhere: the dev container pins a full release to verify
    # its tarball, but every other copy names the major alone. The CI workflow
    # holds several sightings on its own, and the release builds Windows's.
    node = [
        find("Dockerfile", r"^FROM node:(\d+)-alpine@sha256:[0-9a-f]{64}"),
        find(".devcontainer/Dockerfile", r"^ARG NODE_VERSION=(\d+)\."),
        find("site/.node-version", r"^(\d+)"),
    ]
    for workflow in (".github/workflows/ci.yml", ".github/workflows/release.yml"):
        # Quoted or not, as YAML reads both alike. A line read as nothing would
        # leave the workflow out of the comparison while the check still passed.
        declared = re.findall(r"^\s*node-version:\s*(.+?)\s*$", read(workflow), re.MULTILINE)
        read_back = [re.match(r"""['"]?(\d+)\b""", value) for value in declared]
        versions = sorted({match.group(1) for match in read_back if match})
        unreadable = [value for value, match in zip(declared, read_back) if not match]
        if not declared or unreadable:
            failures.append(
                f"The Node version of {workflow} cannot be read: "
                + (", ".join(unreadable) if unreadable else "no node-version line")
            )
        elif len(versions) > 1:
            failures.append(f"{workflow} asks for several Node versions: {', '.join(versions)}")
        else:
            node.append((workflow, versions[0]))
    failures += agree("The Node major version", node)

    # --- Playwright -----------------------------------------------------------
    # The dev container installs the browser for one version and the frontend
    # runs the tests with another: a Dependabot bump of `@playwright/test`
    # alone leaves `install-deps` fetching for a release the lockfile no longer
    # names, which surfaces as a browser that will not launch.
    failures += agree(
        "The Playwright version",
        [
            find(".devcontainer/Dockerfile", r"^ARG PLAYWRIGHT_VERSION=([\d.]+)"),
            find(
                "frontend/package-lock.json",
                r'"node_modules/@playwright/test":\s*\{\s*"version":\s*"([\d.]+)"',
            ),
        ],
    )

    # --- The tools CI runs ------------------------------------------------------
    # CI fetches each from its release, and the dev container installs the
    # same, so a check passing here passes there. The version and the amd64 sum
    # are written once in each file. cargo-deny and cargo-llvm-cov come through
    # an action, which verifies the download itself and takes the version alone.
    for name, release, arg in (
        ("actionlint", r"rhysd/actionlint/releases/download/v([\d.]+)/", "ACTIONLINT"),
        ("hadolint", r"hadolint/hadolint/releases/download/v([\d.]+)/", "HADOLINT"),
        ("gitleaks", r"gitleaks/gitleaks/releases/download/v([\d.]+)/", "GITLEAKS"),
        ("oasdiff", r"oasdiff/oasdiff/releases/download/v([\d.]+)/", "OASDIFF"),
        ("shellcheck", r"koalaman/shellcheck/releases/download/v([\d.]+)/", "SHELLCHECK"),
        ("ruff", r"astral-sh/ruff/releases/download/([\d.]+)/", "RUFF"),
    ):
        failures += agree(
            f"The {name} version",
            [
                find(".github/workflows/ci.yml", release),
                find(".devcontainer/Dockerfile", rf"^ARG {arg}_VERSION=([\d.]+)$"),
            ],
        )
        failures += agree(
            f"The {name} amd64 checksum",
            [
                find(".github/workflows/ci.yml", rf"^\s*{arg}_SHA256:\s*([0-9a-f]{{64}})$"),
                find(".devcontainer/Dockerfile", rf"^ARG {arg}_SHA256_X64=([0-9a-f]{{64}})$"),
            ],
        )
    for name, arg in (("cargo-deny", "CARGO_DENY"), ("cargo-llvm-cov", "CARGO_LLVM_COV")):
        failures += agree(
            f"The {name} version",
            [
                find(".github/workflows/ci.yml", rf"^\s*tool:\s*{name}@([\d.]+)$"),
                find(".devcontainer/Dockerfile", rf"^ARG {arg}_VERSION=([\d.]+)$"),
            ]
            # The weekly audit of advisories runs cargo-deny too.
            + ([find(".github/workflows/advisories.yml", rf"^\s*tool:\s*{name}@([\d.]+)$")] if name == "cargo-deny" else []),
        )
    failures += agree(
        "The cargo-mutants version",
        [
            find(".github/workflows/mutants.yml", r"^\s*tool:\s*cargo-mutants@([\d.]+)$"),
            find(".devcontainer/Dockerfile", r"^ARG CARGO_MUTANTS_VERSION=([\d.]+)$"),
        ],
    )

    # --- The notices ----------------------------------------------------------
    # The image writes the crates' notices with `cargo about`, and the backend job
    # and the dev container check they still generate with the same release. Both
    # architectures are built, so both sums are compared.
    for label, suffix in (("version", r"VERSION=([\d.]+)"),
                          ("amd64 checksum", r"SHA256_X64=([0-9a-f]{64})"),
                          ("arm64 checksum", r"SHA256_ARM64=([0-9a-f]{64})")):
        failures += agree(
            f"The cargo-about {label}",
            [
                find("Dockerfile", rf"^ARG CARGO_ABOUT_{suffix}$"),
                find(".devcontainer/Dockerfile", rf"^ARG CARGO_ABOUT_{suffix}$"),
            ]
            + (
                find_all(".github/workflows/ci.yml", r"^\s*tool:\s*cargo-about@([\d.]+)$")
                + find_all(".github/workflows/release.yml", r"^\s*tool:\s*cargo-about@([\d.]+)$")
                if label == "version" else []
            ),
        )
    # The release builds the Windows binary with the `cargo auditable` the image installs.
    failures += agree(
        "The cargo-auditable version",
        [
            find("Dockerfile", r"^ARG CARGO_AUDITABLE_VERSION=([\d.]+)$"),
            *find_all(".github/workflows/release.yml", r"^\s*tool:\s*cargo-auditable@([\d.]+)$"),
        ],
    )

    # BuildKit runs every image build. Each `setup-buildx-action` names it by
    # digest, and Dependabot reads none of them.
    failures += agree(
        "The BuildKit image",
        find_all(".github/workflows/release.yml", r"image=moby/buildkit:(v[\d.]+@sha256:[0-9a-f]{64})$")
        + find_all(".github/workflows/docker.yml", r"image=moby/buildkit:(v[\d.]+@sha256:[0-9a-f]{64})$"),
    )
    buildkit_steps = sum(
        read(workflow).count("uses: docker/setup-buildx-action@")
        for workflow in (".github/workflows/release.yml", ".github/workflows/docker.yml")
    )
    buildkit_pins = sum(
        read(workflow).count("image=moby/buildkit:")
        for workflow in (".github/workflows/release.yml", ".github/workflows/docker.yml")
    )
    if buildkit_pins != buildkit_steps:
        failures.append(
            f"{buildkit_steps} setup-buildx-action steps name {buildkit_pins} pinned BuildKit "
            "images: each one needs `driver-opts: image=moby/buildkit:vX@sha256:...`"
        )

    # --- The runners -----------------------------------------------------------
    # GitHub moves `ubuntu-latest`, `windows-latest` and `macos-latest` on a day nobody chose, and
    # has no such label for arm64, so every job names its release, one Ubuntu on both
    # architectures, one Windows and one macOS.
    labels, windows, macos = [], [], []
    for workflow in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
        relative = str(workflow.relative_to(ROOT))
        for label in re.findall(r"^\s*(?:runs-on|runner):\s*([^\s$][^\s]*)\s*$", workflow.read_text(), re.MULTILINE):
            release = re.fullmatch(r"ubuntu-(\d+\.\d+)(?:-arm)?", label)
            windows_release = re.fullmatch(r"windows-(\d{4})", label)
            macos_release = re.fullmatch(r"macos-(\d+)(?:-intel)?", label)
            if release:
                labels.append((relative, release.group(1)))
            elif windows_release:
                windows.append((relative, windows_release.group(1)))
            elif macos_release:
                macos.append((relative, macos_release.group(1)))
            else:
                failures.append(
                    f"{relative} runs a job on {label}: name its release, as ubuntu-24.04, "
                    "windows-2025 or macos-15"
                )
    failures += agree("The Ubuntu release of the runners", labels or [None])
    if windows:
        failures += agree("The Windows release of the runners", windows)
    if macos:
        failures += agree("The macOS release of the runners", macos)

    # --- Coverage floors ------------------------------------------------------
    # CI enforces the backend floor and Vitest the frontend ones. The commands
    # and the prose a person reads repeat them, and raising a floor in one
    # place alone leaves the others asking for less.
    failures += agree(
        "The backend coverage floor",
        [
            find(".github/workflows/ci.yml", r"--fail-under-lines (\d+)"),
            find("CONTRIBUTING.md", r"--fail-under-lines (\d+)"),
            find("CONTRIBUTING.md", r"(\d+) % of backend lines"),
            find("CLAUDE.md", r"--fail-under-lines (\d+)"),
        ],
    )
    floors = re.search(
        r"statements: (\d+),\s*branches: (\d+),\s*functions: (\d+),\s*lines: (\d+),",
        read("frontend/vite.config.ts"),
    )
    contributing = re.search(
        r"(\d+) / (\d+) / (\d+) / (\d+) for frontend\s+statements, branches, functions and lines",
        read("CONTRIBUTING.md"),
    )
    if not floors or not contributing:
        failures.append("The frontend coverage floors: a pattern matched nothing")
    else:
        failures += agree(
            "The list of frontend coverage floors",
            [
                ("frontend/vite.config.ts", " / ".join(floors.groups())),
                ("CONTRIBUTING.md", " / ".join(contributing.groups())),
            ],
        )
    failures += agree(
        "The per-file frontend coverage floor",
        [
            find("frontend/vite.config.ts", r"perFile: \{ statements: (\d+),"),
            find("CONTRIBUTING.md", r"with (\d+) % of each of the four in every frontend file"),
        ],
    )

    # --- Routarr's own version ----------------------------------------------
    # `Cargo.toml` is the one that counts: the tag names it, and the showcase
    # page is checked against it. The others are carried along, so the only
    # question is whether a bump reached them. The pinned contract states it
    # as its own version, which `cargo test contract` writes again.
    product = find("backend/Cargo.toml", r'^version\s*=\s*"([^"]+)"')
    failures += agree(
        "The Routarr version",
        [
            product,
            find("frontend/package.json", r'^\s*"version":\s*"([^"]+)"'),
            find("site/package.json", r'^\s*"version":\s*"([^"]+)"'),
            find("backend/openapi/v1.json", r'^    "version":\s*"([^"]+)"'),
        ],
    )

    # Before 1.0 a minor release may break an installation, so the install snippets follow the
    # minor line the crate is on, and an automatic update stays within it.
    if product:
        minor = ".".join(product[1].split(".")[:2])
        snippets = [
            sighting
            for relative in ("README.md", "OPERATING.md", "site/src/components/sections/Start.astro",
                             "site/src/llms.txt")
            for sighting in find_all(relative, r"ghcr\.io/routarr/routarr:([^\s<\"'`),]+)")
        ]
        failures += agree(f"The image tag the install snippets name (the crate's minor is {minor})",
                          [("backend/Cargo.toml", minor), *snippets])
        lines = [
            sighting
            for relative in ("OPERATING.md", "site/src/components/sections/Start.astro",
                             "site/src/llms.txt")
            for pattern in (r"packages\.routarr\.app/apt ([0-9][^\s\"'`]*) main",
                            r"packages\.routarr\.app/rpm/routarr-([0-9][^\s\"'`]*)\.repo")
            for sighting in find_all(relative, pattern)
        ]
        failures += agree(f"The repository line the install snippets name (the crate's minor is "
                          f"{minor})", [("backend/Cargo.toml", minor), *lines])

    failures += from_lines_parse()

    if failures:
        print("check-versions: a version is not the same everywhere\n", file=sys.stderr)
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
        return 1

    print(
        f"check-versions: Routarr {product[1] if product else '?'}, Rust "
        f"{channel[1] if channel else '?'} and Node "
        f"{node[0][1] if node[0] else '?'} agree everywhere they are written"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
