#!/usr/bin/env python3
"""Install Routarr's macOS package, check what it does, and remove it.

    python3 scripts/smoke-macos.py PKG [NEXT_PKG]

macOS only, run by a user sudo lets in without a password, on a machine of no other use such as
a CI runner. The package must leave the daemon running as the hidden account _routarr and
answering on port 9876, the first-run command of `ApiKeyGate.svelte` printing its key, its data
folder closed to every other user, both slices of the binary running, a crash restarted, a clean
stop, a refused configuration left down, and commands run by hand reaching its library. NEXT_PKG,
a later version, must upgrade it in place. Removed, it must leave its library, which a new
install takes back, and `--purge` must leave nothing.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GATE = ROOT / "frontend" / "src" / "components" / "ApiKeyGate.svelte"
LABEL = "app.routarr"
ACCOUNT = "_routarr"
PROGRAM = Path("/usr/local/routarr")
BINARY = PROGRAM / "routarr"
PLIST = Path(f"/Library/LaunchDaemons/{LABEL}.plist")
DATA = Path("/Library/Application Support/Routarr")
LOG = Path("/Library/Logs/Routarr/routarr.log")


def run(
    *command: str,
    check: bool = True,
    cwd: str | None = None,
    input_text: str | None = None,
) -> subprocess.CompletedProcess[str]:
    done = subprocess.run(
        command,
        capture_output=True,
        text=True,
        check=False,
        cwd=cwd,
        input=input_text,
        timeout=120,
    )
    if check and done.returncode != 0:
        raise SystemExit(
            f"{' '.join(command)} ended with {done.returncode}:\n{done.stdout}{done.stderr}"
        )
    return done


def sudo(
    *command: str,
    check: bool = True,
    cwd: str | None = None,
    input_text: str | None = None,
) -> subprocess.CompletedProcess[str]:
    return run("sudo", "-n", *command, check=check, cwd=cwd, input_text=input_text)


def check(holds: bool, what: str) -> None:
    if not holds:
        raise SystemExit(f"FAILED: {what}")
    print(f"ok: {what}")


def until(what: str, reached, seconds: float = 90) -> None:
    deadline = time.monotonic() + seconds
    while not reached():
        if time.monotonic() > deadline:
            raise SystemExit(f"FAILED: never {what} within {seconds:.0f} s")
        time.sleep(1)
    print(f"ok: {what}")


def daemon() -> dict[str, str] | None:
    """The state, pid and last exit code launchd prints, or None once it knows no such job."""
    shown = sudo("launchctl", "print", f"system/{LABEL}", check=False)
    if shown.returncode != 0:
        return None
    found = {}
    for key in ("state", "pid", "last exit code"):
        value = re.search(rf"^\s*{key} = (.+)$", shown.stdout, re.MULTILINE)
        if value:
            found[key] = value.group(1).strip()
    return found


def running() -> bool:
    return (daemon() or {}).get("state") == "running"


def exited_with() -> str | None:
    """The status of the daemon's last exit, once it is no longer running."""
    state = daemon() or {}
    if state.get("state") == "running":
        return None
    code = re.match(r"(\d+)", state.get("last exit code", ""))
    return code.group(1) if code else None


def answers(port: int = 9876) -> bool:
    try:
        with urllib.request.urlopen(
            f"http://127.0.0.1:{port}/api/v1/ping", timeout=3
        ) as reply:
            return reply.status == 200
    except OSError:
        return False


def get_json(path: str) -> dict:
    with urllib.request.urlopen(f"http://127.0.0.1:9876{path}", timeout=5) as reply:
        return json.load(reply)


def owner_and_mode(path: Path) -> str:
    return sudo("stat", "-f", "%Su %Sg %Lp", str(path)).stdout.strip()


def read(path: Path) -> str:
    return sudo("cat", str(path)).stdout


def key_command() -> str:
    """The first-run screen's command for the macOS installer, as the interface shows it."""
    found = re.search(
        r"const MACOS_KEY_COMMAND = '(.*)';", GATE.read_text(encoding="utf-8")
    )
    if not found:
        raise SystemExit(f"{GATE} names no MACOS_KEY_COMMAND")
    return found.group(1)


def install(pkg: Path) -> None:
    done = sudo("installer", "-pkg", str(pkg), "-target", "/", check=False)
    if done.returncode != 0:
        log = sudo("tail", "-n", "60", "/var/log/install.log", check=False).stdout
        raise SystemExit(
            f"installer ended with {done.returncode}:\n{done.stdout}{done.stderr}\n{log}"
        )


def account() -> dict[str, str] | None:
    shown = run(
        "dscl",
        ".",
        "-read",
        f"/Users/{ACCOUNT}",
        "UniqueID",
        "IsHidden",
        "UserShell",
        check=False,
    )
    if shown.returncode != 0:
        return None
    # A native attribute is printed with its type, as `dsAttrTypeNative:IsHidden: 1`.
    found = re.findall(
        r"^(?:dsAttrTypeNative:)?(\w+): (.+)$", shown.stdout, re.MULTILINE
    )
    return dict(found)


def as_installed() -> None:
    until("the daemon runs", running)
    until("Routarr answers on port 9876", answers)
    check(get_json("/api/v1/auth/mode")["install"] == "macos", "it says the installer")
    pid = daemon()["pid"]
    user = run("ps", "-o", "user=", "-p", pid).stdout.strip()
    check(user == ACCOUNT, f"it runs as {ACCOUNT}, not {user}")
    made = account()
    check(
        made is not None and made.get("IsHidden") == "1",
        f"the account is hidden: {made}",
    )
    check(
        450 <= int(made["UniqueID"]) < 500 and made["UserShell"] == "/usr/bin/false",
        f"the account is a system one with no shell: {made}",
    )


def by_hand() -> None:
    """Commands run as the daemon's account read its settings and its library, and root is
    told to run them so. Each runs from a folder the account cannot search, as a Terminal
    opened in a home folder leaves `sudo -u` there."""
    with tempfile.TemporaryDirectory() as closed:
        done = sudo(
            "-u",
            ACCOUNT,
            str(BINARY),
            "reset-account",
            "--force",
            check=False,
            cwd=closed,
        )
        check(
            done.returncode == 0
            and str(DATA / "routarr.password") in done.stdout + done.stderr,
            f"a command run as {ACCOUNT} reaches the library: {done.stdout}{done.stderr}",
        )
        done = sudo(str(BINARY), "reset-account", "--force", check=False, cwd=closed)
        check(
            done.returncode == 78 and f"sudo -u {ACCOUNT}" in done.stderr,
            f"run as root, a command is told to use sudo -u {ACCOUNT}: {done.stderr}",
        )
        # Refused at once, or ended by the port the daemon holds.
        done = sudo("-u", ACCOUNT, str(BINARY), check=False, cwd=closed)
        check(
            "Another Routarr is running" in done.stdout + done.stderr,
            "a second server on the library is refused",
        )


def stops_and_restarts() -> None:
    before = daemon()["pid"]
    sudo("launchctl", "kill", "SIGABRT", f"system/{LABEL}")
    until(
        "a crash restarts it",
        lambda: running() and daemon().get("pid") != before and answers(),
    )

    logged = len(read(LOG))
    sudo("launchctl", "kill", "SIGTERM", f"system/{LABEL}")
    until("a stop ends it", lambda: exited_with() is not None, 60)
    check(exited_with() == "0", "it stops with no error")
    check(
        "Routarr stopped cleanly" in read(LOG)[logged:],
        "it stops cleanly, as its log says",
    )
    # Past launchd's 10 s between two starts.
    time.sleep(15)
    check(not running(), "a clean stop stays stopped")

    settings = DATA / "routarr.env"
    kept = read(settings)
    # The first line naming a variable is the one read, so the line itself changes.
    refused = kept.replace("ROUTARR_PORT=9876", "ROUTARR_PORT=not-a-port")
    sudo("tee", str(settings), input_text=refused)
    logged = len(read(LOG))
    try:
        sudo("launchctl", "kickstart", f"system/{LABEL}")
        until(
            "a refused configuration ends it with the status 78",
            lambda: exited_with() == "78",
            60,
        )
        time.sleep(15)
        check(not running(), "launchd leaves a refused configuration stopped")
        check("ROUTARR_PORT" in read(LOG)[logged:], "its log says why")
    finally:
        sudo("tee", str(settings), input_text=kept)
    sudo("launchctl", "kickstart", f"system/{LABEL}")
    until("it starts again", answers)


def upgraded(pkg: Path) -> None:
    """The next release over this one: one Routarr installed, its daemon back as its account,
    its key and a line of settings written by hand kept."""
    settings = DATA / "routarr.env"
    by_hand_line = "# Written by hand, kept across an upgrade.\n"
    sudo("tee", str(settings), input_text=read(settings) + by_hand_line)
    key = read(DATA / "routarr.api_key").strip()
    install(pkg)
    as_installed()
    version = re.match(r"routarr-(.+)-macos\.pkg$", pkg.name).group(1)
    receipt = run("pkgutil", "--pkg-info", LABEL).stdout
    check(f"version: {version}" in receipt, f"the receipt names {version}")
    check(by_hand_line in read(settings), "the settings written by hand stay")
    check(read(DATA / "routarr.api_key").strip() == key, "the key stays")


def removed(purge: bool) -> None:
    uninstall = [str(PROGRAM / "uninstall.sh"), *(["--purge"] if purge else [])]
    sudo(*uninstall)
    check(daemon() is None, "the daemon is gone")
    check(
        not PROGRAM.exists() and not PLIST.exists(),
        "the program and the plist are gone",
    )
    check(
        run("pkgutil", "--pkg-info", LABEL, check=False).returncode != 0,
        "the receipt is gone",
    )
    if purge:
        check(
            sudo("test", "-e", str(DATA), check=False).returncode != 0
            and not LOG.parent.exists(),
            "--purge removes the library and the log",
        )
        check(account() is None, "--purge removes the account")
    else:
        check(
            sudo("test", "-f", str(DATA / "routarr.db"), check=False).returncode == 0
            and sudo("test", "-f", str(DATA / "routarr.env"), check=False).returncode
            == 0,
            "the library and the settings stay",
        )
        check(account() is not None, "the account that owns them stays")


def main(argv: list[str]) -> int:
    if len(argv) not in (1, 2) or sys.platform != "darwin":
        print(__doc__, file=sys.stderr)
        return 2
    pkg, *upgrade = (Path(arg).resolve() for arg in argv)

    install(pkg)
    as_installed()
    key = run("/bin/sh", "-c", key_command()).stdout.strip()
    check(
        re.fullmatch(r"[0-9a-f]{64}", key) is not None,
        "the first-run command prints the key",
    )
    check(
        owner_and_mode(DATA) == f"{ACCOUNT} {ACCOUNT} 700",
        "the data folder is the daemon's alone",
    )
    for private in ("routarr.env", "routarr.db", "routarr.api_key"):
        check(
            owner_and_mode(DATA / private).endswith(" 600"),
            f"{private} is the daemon's alone",
        )
    for arch in ("arm64", "x86_64"):
        said = run("arch", f"-{arch}", str(BINARY), "--version").stdout
        check(said.startswith("routarr "), f"the {arch} slice runs")
    by_hand()
    stops_and_restarts()

    if upgrade:
        upgraded(upgrade[0])
    removed(purge=False)
    install(pkg)
    as_installed()
    check(
        run("/bin/sh", "-c", key_command()).stdout.strip() == key,
        "a new install takes the library back",
    )
    removed(purge=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
