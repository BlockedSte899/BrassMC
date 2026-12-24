"""Fresh hosted Windows CI only; Python 3.11+ with tomllib.

Run only the fixed CLI cases below while action dispatch is disabled.
Runner checks and environment overrides are not a security boundary.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
BINARIES = ("brassmc.exe", "zincmc.exe", "mc-server-manager.exe")
ID = "тест & $literal 服务器"


def require(condition, label):
    if not condition:
        raise RuntimeError(label)


def unique_fields(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate JSON field")
    return result


def check_json(data, version, code):
    require(data.endswith(b"\n") and data.count(b"\n") == 1, "expected one JSON line")
    document = json.loads(data.decode("utf-8"), object_pairs_hook=unique_fields)
    message = document["result"]["error"]["message"]
    require(isinstance(message, str) and message.strip(), "missing diagnostic")
    require(document == {
        "protocol": 3,
        "version": version,
        "result": {"outcome": "error", "error": {"code": code, "message": message}},
    }, "unexpected CLI envelope")


def check_binary(exe, version, env):
    count = 0

    def run(args, expected, stdout=subprocess.PIPE, stderr=subprocess.PIPE):
        nonlocal count
        require(args, "refusing GUI launch")
        result = subprocess.run(
            [str(exe), *args], cwd=exe.parent, env=env, stdin=subprocess.DEVNULL,
            stdout=stdout, stderr=stderr, timeout=10, shell=False, check=False,
        )
        require(result.returncode == expected,
                f"{exe.name} {args[0]}: expected exit {expected}, got {result.returncode}")
        count += 1
        return result

    version_line = f"BrassMC {version}\n".encode()
    result = run(["--version"], 0)
    require(result.stdout == version_line and result.stderr == b"", "version streams")
    result = run(["--help"], 0)
    require(result.stdout.startswith(b"BrassMC local CLI (Windows)\n")
            and b"not_supported" in result.stdout and result.stderr == b"", "Windows help")

    # A quoted, multi-word literal must reach the parser as one valid ID.
    for args in (["list"], ["status"], ["status", ID], ["start", ID],
                 ["stop", ID], ["restart", ID]):
        result = run([*args, "--json"], 1)
        require(result.stderr == b"", "unexpected JSON stderr")
        check_json(result.stdout, version, "not_supported")

    with tempfile.TemporaryFile(dir=exe.parent) as out:
        result = run(["--json", "status", "../invalid"], 2, stdout=out)
        require(result.stderr == b"", "JSON usage leaked to stderr")
        out.seek(0)
        check_json(out.read(), version, "usage")

    with tempfile.TemporaryFile(dir=exe.parent) as err:
        result = run(["start"], 2, stderr=err)
        err.seek(0)
        require(result.stdout == b"" and err.read().startswith(b"BrassMC [usage]: "),
                "human usage must use stderr only")

    # No reader remains. An otherwise successful command must not report
    # success, panic, or print the lost stdout document to stderr.
    reader, writer = os.pipe()
    os.close(reader)
    with os.fdopen(writer, "wb", buffering=0) as broken:
        result = run(["--version"], 1, stdout=broken)
        require(result.stderr == b"", "broken output fallback or panic")
    require(count == 11, "incomplete release CLI checks")
    print(f"{exe.name}: release CLI redirects and exit codes verified")
    return count


def main():
    require(sys.version_info >= (3, 11),
            "Windows release CLI checks require Python 3.11+ with tomllib")
    require(len(sys.argv) == 1, "no arguments accepted")
    require(sys.platform == "win32"
            and os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.environ.get("GITHUB_JOB") == "windows"
            and os.environ.get("BRASSMC_RELEASE_CLI_CI") == "1",
            "requires the opted-in Windows job on a disposable GitHub-hosted runner")
    scratch = Path(os.environ["RUNNER_TEMP"])
    require(scratch.is_absolute() and scratch.is_dir(), "expected an absolute runner temp directory")
    import tomllib

    with (ROOT / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    with tempfile.TemporaryDirectory(prefix="Brass CLI ", dir=scratch) as tmp:
        work = Path(tmp)
        for name in BINARIES:
            shutil.copyfile(ROOT / "target" / "release" / name, work / name)
        env = os.environ.copy()
        # Precaution only: Windows Known Folders may ignore these overrides.
        # Do not query, inspect or clean any real profile directory.
        for key in ("APPDATA", "LOCALAPPDATA", "USERPROFILE", "TMP", "TEMP"):
            env[key] = tmp
        count = sum(check_binary(work / name, version, env) for name in BINARIES)
    print(f"WINDOWS_RELEASE_CLI_REDIRECTS_VERIFIED binaries={len(BINARIES)} cases={count}")


if __name__ == "__main__":
    main()
