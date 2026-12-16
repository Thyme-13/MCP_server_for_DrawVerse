#!/usr/bin/env python3
"""Install this MCP server for a local MCP client.

What it does, in order:

1. checks that cargo is present and new enough (the crate needs Rust 1.88);
2. makes sure the DrawVerse kernel sits in the sibling directory the crate's
   path dependencies point at (../DrawVerse), cloning it if it is missing;
3. builds the server with `cargo build --locked`;
4. runs the produced binary with `--version` as a smoke test;
5. prints the client configuration, and writes it only when asked to.

Standard library only, no third-party packages. Nothing is written inside the
crate: the build artefacts land in ../.cache/mcp-server-for-drawverse-target,
which is where .cargo/config.toml already points.

Usage:
    python install.py
    python install.py --write-config
    python install.py --debug --export-root D:/art
    python install.py --no-build --write-config ./my-client.json
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import subprocess
import sys
from datetime import datetime
from pathlib import Path

KERNEL_REPO = "https://github.com/MoHanFox/DrawVerse.git"
MIN_RUST = (1, 88)
SERVER_NAME = "drawverse"
CRATE_NAME = "mcp-server-for-drawverse"
# .cargo/config.toml redirects target-dir here, i.e. outside the crate.
TARGET_DIR = Path(".cache") / "mcp-server-for-drawverse-target"


def log(message: str) -> None:
    """Progress goes to stderr so stdout stays a single JSON document."""
    print(message, file=sys.stderr, flush=True)


def fail(message: str, hint: str = "") -> "None":
    log("error: " + message)
    if hint:
        log("hint: " + hint)
    raise SystemExit(1)


def run(command, cwd=None, capture=False):
    try:
        return subprocess.run(
            command,
            cwd=str(cwd) if cwd else None,
            check=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            stdout=subprocess.PIPE if capture else None,
            stderr=subprocess.PIPE if capture else None,
        )
    except FileNotFoundError:
        fail(
            "command not found: " + command[0],
            "install the Rust toolchain from https://rustup.rs and reopen the shell",
        )
    except subprocess.CalledProcessError as error:
        detail = ""
        if capture and error.stderr:
            detail = "\n" + error.stderr.strip()
        fail(
            "command failed (exit %d): %s%s" % (error.returncode, " ".join(command), detail),
            "fix the reported error and run this script again",
        )


def rust_version() -> str:
    output = run(["cargo", "--version"], capture=True).stdout.strip()
    if not output.startswith("cargo "):
        fail("unexpected `cargo --version` output: " + output)
    return output


def check_rust() -> str:
    version = rust_version()
    parts = version.split()[1].split(".")
    try:
        major, minor = int(parts[0]), int(parts[1])
    except (IndexError, ValueError):
        fail("cannot parse the cargo version: " + version)
    log("found " + version)
    if (major, minor) < MIN_RUST:
        fail(
            "Rust %d.%d is too old; this crate needs %d.%d"
            % (major, minor, MIN_RUST[0], MIN_RUST[1]),
            "run `rustup update stable` (the kernel's ORA writer pins zip 9.0.5, "
            "which refuses to build below 1.88)",
        )
    return version


def ensure_kernel(parent: Path, repo: str, allow_clone: bool) -> Path:
    kernel = parent / "DrawVerse"
    marker = kernel / "core" / "Cargo.toml"
    if marker.is_file():
        log("kernel: " + str(kernel))
        return kernel
    if not allow_clone:
        fail(
            "the DrawVerse kernel is missing at " + str(kernel),
            "clone it next to this crate, or drop --no-clone to let this script do it",
        )
    log("kernel missing, cloning " + repo + " into " + str(kernel))
    if not shutil.which("git"):
        fail("git is required to fetch the kernel", "install git and run this script again")
    run(["git", "clone", "--depth", "1", repo, str(kernel)])
    if not marker.is_file():
        fail("the clone finished but " + str(marker) + " does not exist")
    return kernel


def binary_path(root: Path, release: bool) -> Path:
    """Where cargo puts the binary.

    An explicit CARGO_TARGET_DIR wins (it overrides .cargo/config.toml, and is
    how CI builds run); a relative value resolves against the crate root, which
    is cargo's working directory when this script invokes it.
    """
    profile = "release" if release else "debug"
    override = os.environ.get("CARGO_TARGET_DIR")
    target = Path(override) if override else root.parent / TARGET_DIR
    if not target.is_absolute():
        target = (root / target).resolve()
    suffix = ".exe" if platform.system() == "Windows" else ""
    return target / profile / (CRATE_NAME + suffix)


def build(root: Path, release: bool) -> Path:
    profile = "release" if release else "debug"
    command = ["cargo", "build", "--locked"]
    if release:
        command.append("--release")
    log("building (%s): %s" % (profile, " ".join(command)))
    run(command, cwd=root)

    binary = binary_path(root, release)
    if not binary.is_file():
        fail(
            "build succeeded but no binary at " + str(binary),
            "CARGO_TARGET_DIR or .cargo/config.toml may point somewhere else",
        )
    return binary


def verify(binary: Path) -> str:
    output = run([str(binary), "--version"], capture=True).stdout.strip()
    log("smoke test: " + output)
    return output


def export_root_of(parent: Path) -> Path:
    return parent / "out"


def config_for(binary: Path, export_root: Path) -> dict:
    return {
        "mcpServers": {
            SERVER_NAME: {
                "command": binary.as_posix(),
                "args": ["--export-root", export_root.as_posix()],
            }
        }
    }


def default_config_path() -> Path:
    home = Path.home()
    if platform.system() == "Windows":
        appdata = os.environ.get("APPDATA")
        base = Path(appdata) if appdata else home / "AppData" / "Roaming"
        return base / "Claude" / "claude_desktop_config.json"
    if platform.system() == "Darwin":
        return home / "Library" / "Application Support" / "Claude" / "claude_desktop_config.json"
    return home / ".config" / "Claude" / "claude_desktop_config.json"


def write_config(path: Path, entry: dict) -> None:
    """Merge one server entry, keeping every other key the file already has."""
    if path.exists() and path.stat().st_size:
        try:
            document = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            fail(
                "cannot read " + str(path) + " as JSON: " + str(error),
                "fix the file by hand, or pass another path with --write-config",
            )
        if not isinstance(document, dict):
            fail(str(path) + " does not contain a JSON object")
        stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
        backup = path.with_name(path.name + ".bak-" + stamp)
        shutil.copy2(path, backup)
        log("backup: " + str(backup))
    else:
        document = {}
        path.parent.mkdir(parents=True, exist_ok=True)

    servers = document.setdefault("mcpServers", {})
    if not isinstance(servers, dict):
        fail("`mcpServers` in " + str(path) + " is not a JSON object")
    replaced = SERVER_NAME in servers
    servers[SERVER_NAME] = entry

    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(
        json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    os.replace(temporary, path)
    log(("replaced " if replaced else "added ") + SERVER_NAME + " in " + str(path))


def main(argv=None) -> int:
    root = Path(__file__).resolve().parent
    parent = root.parent

    parser = argparse.ArgumentParser(
        description="Build this MCP server and point a local MCP client at it.",
        epilog="Nothing is written inside the crate: build output goes to "
        + str(TARGET_DIR)
        + " next to the crate.",
    )
    parser.add_argument("--debug", action="store_true", help="build the debug profile instead of release")
    parser.add_argument("--no-build", action="store_true", help="skip cargo build and reuse the existing binary")
    parser.add_argument(
        "--no-clone",
        action="store_true",
        help="fail instead of cloning the kernel when ../DrawVerse is missing",
    )
    parser.add_argument(
        "--kernel-repo",
        default=KERNEL_REPO,
        help="kernel repository to clone (default: %(default)s)",
    )
    parser.add_argument(
        "--export-root",
        default=None,
        help="directory the server is allowed to export into (default: ../out next to the crate)",
    )
    parser.add_argument(
        "--write-config",
        nargs="?",
        const="auto",
        default=None,
        metavar="PATH",
        help="also write the client config; without a path the Claude Desktop default is used",
    )
    args = parser.parse_args(argv)

    if sys.version_info < (3, 8):
        fail("Python 3.8 or newer is required, found " + platform.python_version())

    if not (root / "Cargo.toml").is_file():
        fail(
            str(root) + " does not look like the crate root",
            "run this script from the repository it was cloned with",
        )

    check_rust()
    ensure_kernel(parent, args.kernel_repo, allow_clone=not args.no_clone)

    if args.no_build:
        binary = binary_path(root, release=not args.debug)
        if not binary.is_file():
            fail(
                "--no-build was given but no binary exists at " + str(binary),
                "run this script without --no-build",
            )
    else:
        binary = build(root, release=not args.debug)

    verify(binary)

    export_root = Path(args.export_root).resolve() if args.export_root else export_root_of(parent)
    config = config_for(binary, export_root)
    entry = config["mcpServers"][SERVER_NAME]

    if args.write_config is not None:
        path = default_config_path() if args.write_config == "auto" else Path(args.write_config)
        path = path.expanduser().resolve()
        write_config(path, entry)
        log("restart the client for the new server to be picked up")

    print(json.dumps(config, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        log("interrupted")
        raise SystemExit(130)
