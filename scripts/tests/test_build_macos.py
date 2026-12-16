"""`scripts/build-macos.py`, the macOS package, and `packaging/macos/`."""

import os
import plistlib
import re
import shutil
import struct
import tempfile
import tomllib
import unittest
from pathlib import Path, PurePosixPath
from xml.etree import ElementTree

from _scripts import ROOT, load

build_macos = load("build-macos")
PACKAGING = ROOT / "packaging" / "macos"
ARM64, X86_64 = 0x0100000C, 0x01000007


def universal(*cpus: int) -> bytes:
    """The head of a fat Mach-O file holding a slice for each of `cpus`."""
    head = struct.pack(">II", 0xCAFEBABE, len(cpus))
    for cpu in cpus:
        head += struct.pack(">IIIII", cpu, 0, 0x4000, 0x100, 14)
    return head.ljust(0x100, b"\0")


def thin(cpu: int) -> bytes:
    return struct.pack("<II", 0xFEEDFACF, cpu).ljust(0x100, b"\0")


def rust_constant(path: str, name: str) -> str:
    source = (ROOT / path).read_text(encoding="utf-8")
    return re.search(rf'const {name}: &str = "([^"]+)";', source).group(1)


class BuildMacos(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.binary = self.tmp / "routarr"
        self.binary.write_bytes(universal(ARM64, X86_64))
        self.frontend = self.tmp / "dist"
        (self.frontend / "assets").mkdir(parents=True)
        (self.frontend / "index.html").write_text("<!doctype html>")
        (self.frontend / "assets" / "app.js").write_text("export {}")
        (self.frontend / "third-party-notices.txt").write_text("packages\n")
        self.crates = self.tmp / "crates.txt"
        self.crates.write_text("crates\n")

    def staged(self, name: str = "root") -> Path:
        root = self.tmp / name
        build_macos.stage(root, self.binary, self.frontend, self.crates)
        return root

    def test_the_package_lays_out_the_program_its_interface_and_the_daemon(self):
        root = self.staged()
        laid = sorted(
            str(path.relative_to(root)) for path in root.rglob("*") if path.is_file()
        )
        program = "usr/local/routarr/"
        self.assertEqual(
            laid,
            [
                "Library/LaunchDaemons/app.routarr.plist",
                program + "LICENSE",
                program + "frontend/dist/assets/app.js",
                program + "frontend/dist/index.html",
                program + "frontend/dist/third-party-notices.txt",
                program + "routarr",
                program + "third-party-notices.txt",
                program + "uninstall.sh",
            ],
        )
        notices = (root / program / "third-party-notices.txt").read_text()
        self.assertEqual(notices, "crates\npackages\n")
        served = (root / program / "frontend/dist/third-party-notices.txt").read_text()
        self.assertEqual(served, notices, "the interface serves other notices")
        for executable in ("routarr", "uninstall.sh"):
            self.assertEqual((root / program / executable).stat().st_mode & 0o777, 0o755)
        plist = root / "Library/LaunchDaemons/app.routarr.plist"
        self.assertEqual(plist.stat().st_mode & 0o777, 0o644)

    def test_a_binary_lacking_a_slice_is_refused(self):
        for head in (
            universal(ARM64),
            universal(X86_64),
            thin(ARM64),
            universal(ARM64, X86_64, 0x12),
            b"#!/bin/sh\n",
        ):
            with self.subTest(head[:12].hex()):
                self.binary.write_bytes(head)
                with self.assertRaises(SystemExit):
                    self.staged(f"root-{head[:12].hex()}-{len(list(self.tmp.iterdir()))}")
        self.binary.write_bytes(universal(X86_64, ARM64))
        self.staged("control")

    def test_the_scripts_the_installer_runs_are_executable(self):
        scripts = self.tmp / "scripts"
        build_macos.stage_scripts(scripts)
        for script in ("preinstall", "postinstall"):
            self.assertTrue(os.access(scripts / script, os.X_OK), script)
        self.assertTrue((scripts / "routarr.env").is_file())
        for script in ("scripts/preinstall", "scripts/postinstall", "uninstall.sh"):
            self.assertTrue(os.access(PACKAGING / script, os.X_OK), f"{script} in git")

    def test_the_distribution_names_the_version_and_reads_as_xml(self):
        described = ElementTree.fromstring(build_macos.distribution("0.3.4-rc.1"))
        reference = described.find("pkg-ref[@version]")
        self.assertEqual(reference.get("version"), "0.3.4-rc.1")
        self.assertEqual(reference.get("id"), build_macos.IDENTIFIER)
        self.assertEqual(
            described.find("options").get("hostArchitectures"), "arm64,x86_64"
        )


class Installed(unittest.TestCase):
    """What the package sets and the binary reads, written in several languages."""

    def setUp(self):
        with (PACKAGING / "app.routarr.plist").open("rb") as plist:
            self.daemon = plistlib.load(plist)
        self.settings = (PACKAGING / "scripts" / "routarr.env").read_text()
        self.variables = PurePosixPath(
            rust_constant("backend/src/config.rs", "MACOS_VARIABLES")
        )

    def test_the_daemon_runs_the_binary_that_reads_the_installers_settings(self):
        binary = rust_constant("backend/src/config.rs", "MACOS_BINARY")
        self.assertEqual(self.daemon["Label"], build_macos.IDENTIFIER)
        self.assertEqual(self.daemon["ProgramArguments"], [binary])
        self.assertEqual(
            PurePosixPath(binary).parent, PurePosixPath("/") / build_macos.PROGRAM
        )
        self.assertEqual(self.daemon["WorkingDirectory"], str(self.variables.parent))
        postinstall = (PACKAGING / "scripts" / "postinstall").read_text()
        self.assertIn(f'DATA="{self.variables.parent}"', postinstall)

    def test_the_settings_keep_the_library_beside_them_and_name_the_installation(self):
        library = re.search(r'^ROUTARR_DB_PATH="([^"]+)"$', self.settings, re.MULTILINE)
        self.assertEqual(PurePosixPath(library.group(1)).parent, self.variables.parent)
        self.assertRegex(self.settings, r"(?m)^ROUTARR_INSTALL=macos$")

    def test_the_log_is_where_the_messages_say(self):
        install = (ROOT / "backend/src/install.rs").read_text(encoding="utf-8")
        said = re.search(r'Self::Macos => "(/Library/Logs/[^"]+)"', install).group(1)
        self.assertEqual(self.daemon["EnvironmentVariables"]["ROUTARR_LOG_FILE"], said)
        self.assertEqual(self.daemon["StandardErrorPath"], said)
        self.assertNotIn("StandardOutPath", self.daemon, "every line would be written twice")

    def test_a_refused_configuration_stays_down_and_a_crash_restarts(self):
        self.assertEqual(self.daemon["KeepAlive"], {"Crashed": True})
        self.assertEqual(self.daemon["UserName"], "_routarr")
        self.assertEqual(self.daemon["Umask"], 0o077)
        self.assertGreater(self.daemon["ExitTimeOut"], 25, "a clean stop takes 25 s")

    def test_the_installer_refuses_a_system_older_than_the_binary_starts_on(self):
        config = tomllib.loads((ROOT / "backend/.cargo/config.toml").read_text())
        target = config["env"]["MACOSX_DEPLOYMENT_TARGET"]
        described = ElementTree.fromstring(build_macos.distribution("1.0.0"))
        floor = described.find("allowed-os-versions/os-version").get("min")
        self.assertEqual(floor, target)


if __name__ == "__main__":
    unittest.main()
