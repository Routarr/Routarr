#!/usr/bin/env python3
"""Build Routarr's macOS installer package from a universal release binary.

    python3 scripts/build-macos.py package --version X.Y.Z --binary routarr \\
        --frontend frontend/dist --crates-notices crates.txt --out DIR \\
        [--sign-app IDENTITY --sign-installer IDENTITY]

`package` stages what macOS gets and writes `routarr-X.Y.Z-macos.pkg` into OUT from
`packaging/macos/`, with `pkgbuild` and `productbuild`, so on a Mac. Given the two Developer ID
identities of the keychain, it signs the binary with the hardened runtime and a secure
timestamp, then the package. Notarising the package is the caller's.
"""

from __future__ import annotations

import argparse
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGING = ROOT / "packaging" / "macos"
# The launchd label, the package's identifier and the binary's signing identifier.
IDENTIFIER = "app.routarr"
PROGRAM = Path("usr/local/routarr")
DAEMONS = Path("Library/LaunchDaemons")

# The CPU types of a Mach-O header, and the slices a universal binary must hold.
CPU_TYPES = {0x01000007: "x86_64", 0x0100000C: "arm64"}
UNIVERSAL = {"arm64", "x86_64"}


def slices(binary: Path) -> set[str] | None:
    """The architectures a Mach-O file holds, or None for a file that is none."""
    head = binary.read_bytes()[:4096]
    if len(head) < 8:
        return None
    (magic,) = struct.unpack_from(">I", head)
    if magic in (0xCAFEBABE, 0xCAFEBABF):
        (count,) = struct.unpack_from(">I", head, 4)
        size = 20 if magic == 0xCAFEBABE else 32
        if 8 + count * size > len(head):
            return None
        types = (struct.unpack_from(">I", head, 8 + i * size)[0] for i in range(count))
        return {CPU_TYPES.get(cpu, hex(cpu)) for cpu in types}
    (thin,) = struct.unpack_from("<I", head)
    if thin == 0xFEEDFACF:
        (cpu,) = struct.unpack_from("<I", head, 4)
        return {CPU_TYPES.get(cpu, hex(cpu))}
    return None


def stage(root: Path, binary: Path, frontend: Path, crates_notices: Path) -> Path:
    """Lay out what the package installs under `root`, and answer where the binary is. The
    interface's notices list the packages it bundles: the crates' come first, in one file served
    beside the interface and kept beside the binary."""
    held = slices(binary)
    if held != UNIVERSAL:
        shown = "no Mach-O file" if held is None else ", ".join(sorted(held))
        raise SystemExit(
            f"{binary} is no universal macOS binary of arm64 and x86_64 ({shown})"
        )
    program = root / PROGRAM
    program.mkdir(parents=True)
    installed = program / "routarr"
    shutil.copy2(binary, installed)
    installed.chmod(0o755)
    dist = program / "frontend" / "dist"
    shutil.copytree(frontend, dist)
    packages = dist / "third-party-notices.txt"
    bundled = packages.read_text(encoding="utf-8") if packages.exists() else ""
    notices = crates_notices.read_text(encoding="utf-8") + bundled
    packages.write_text(notices, encoding="utf-8")
    (program / "third-party-notices.txt").write_text(notices, encoding="utf-8")
    shutil.copy2(ROOT / "LICENSE", program / "LICENSE")
    shutil.copy2(PACKAGING / "uninstall.sh", program / "uninstall.sh")
    (program / "uninstall.sh").chmod(0o755)
    (root / DAEMONS).mkdir(parents=True)
    plist = root / DAEMONS / f"{IDENTIFIER}.plist"
    shutil.copy2(PACKAGING / f"{IDENTIFIER}.plist", plist)
    plist.chmod(0o644)
    return installed


def stage_scripts(dest: Path) -> None:
    """The scripts the Installer runs as root, and the settings `postinstall` writes once."""
    shutil.copytree(PACKAGING / "scripts", dest)
    for script in ("preinstall", "postinstall"):
        (dest / script).chmod(0o755)
    (dest / "routarr.env").chmod(0o644)


def distribution(version: str) -> str:
    return (
        (PACKAGING / "distribution.xml")
        .read_text(encoding="utf-8")
        .replace("@VERSION@", version)
    )


def write_pkg(
    root: Path,
    scripts: Path,
    out: Path,
    name: str,
    version: str,
    identities: tuple[str, str] | None,
) -> Path:
    work = root.parent
    component = work / "components"
    component.mkdir()
    subprocess.run(
        [
            "pkgbuild",
            "--root",
            str(root),
            "--identifier",
            IDENTIFIER,
            "--version",
            version,
            "--install-location",
            "/",
            "--scripts",
            str(scripts),
            "--ownership",
            "recommended",
            str(component / "routarr.pkg"),
        ],
        check=True,
    )
    described = work / "distribution.xml"
    described.write_text(distribution(version), encoding="utf-8")
    pkg = out / f"{name}.pkg"
    signed = ["--sign", identities[1], "--timestamp"] if identities else []
    subprocess.run(
        [
            "productbuild",
            "--distribution",
            str(described),
            "--package-path",
            str(component),
            *signed,
            str(pkg),
        ],
        check=True,
    )
    return pkg


def sign_binary(binary: Path, identity: str) -> None:
    """Developer ID with the hardened runtime and a secure timestamp, which notarising asks."""
    subprocess.run(
        [
            "codesign",
            "--force",
            "--options",
            "runtime",
            "--timestamp",
            "--identifier",
            IDENTIFIER,
            "--sign",
            identity,
            str(binary),
        ],
        check=True,
    )


def package(args: argparse.Namespace) -> None:
    if bool(args.sign_app) != bool(args.sign_installer):
        raise SystemExit("--sign-app and --sign-installer go together")
    identities = (args.sign_app, args.sign_installer) if args.sign_app else None
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as staged:
        work = Path(staged)
        root, scripts = work / "root", work / "scripts"
        installed = stage(root, args.binary, args.frontend, args.crates_notices)
        if identities:
            sign_binary(installed, identities[0])
        stage_scripts(scripts)
        print(
            write_pkg(
                root,
                scripts,
                out,
                f"routarr-{args.version}-macos",
                args.version,
                identities,
            )
        )


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    built = commands.add_parser("package", help="build the installer package")
    built.add_argument("--version", required=True)
    built.add_argument("--binary", type=Path, required=True)
    built.add_argument("--frontend", type=Path, required=True)
    built.add_argument("--crates-notices", type=Path, required=True)
    built.add_argument("--out", type=Path, required=True)
    built.add_argument("--sign-app")
    built.add_argument("--sign-installer")
    package(parser.parse_args(argv))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
