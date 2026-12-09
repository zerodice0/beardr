#!/usr/bin/env python3
"""Exercise the plugin installer with real minisign and file-backed download fixtures."""

import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile


def run(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def executable(path, text):
    path.write_text(text)
    path.chmod(0o755)


def main():
    for name in ("git", "minisign", "node"):
        if not shutil.which(name):
            sys.exit(f"Install {name} before running this test.")
    minisign = shutil.which("minisign")
    repo = Path(__file__).resolve().parents[1]
    simulate_macos = sys.argv[1:] == ["--simulate-macos"] and platform.system() == "Linux"
    if sys.argv[1:] and not simulate_macos:
        sys.exit("--simulate-macos is only needed and supported on Linux.")
    if simulate_macos and not shutil.which("bsdtar"):
        sys.exit("Install bsdtar to simulate the macOS installer branch.")
    os_name = "macos" if simulate_macos else {"Linux": "linux", "Darwin": "macos"}[platform.system()]
    cpu = "arm64" if simulate_macos else platform.machine()
    if cpu in ("aarch64", "arm64"):
        cpu = "aarch64" if os_name == "linux" else "arm64"
    target = f"{os_name}-{cpu}"
    tag = "v0.1.0"
    name = f"beardr-gateway-{tag}-{target}.tar.gz"
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        source, checkout, bin_dir, assets, payload = [tmp / name for name in ("source", "checkout", "bin", "assets", "payload")]
        for directory in (source / "scripts", checkout, bin_dir, assets, payload / "frontend/dist"):
            directory.mkdir(parents=True)
        shutil.copy2(repo / "scripts/install-plugin.sh", source / "scripts/")
        (source / "frontend").mkdir()
        (source / "frontend/placeholder").touch()
        (source / ".gitignore").write_text("/target/\n")
        (source / "herdr-plugin.toml").write_text(f'version = "{tag[1:]}"\n')
        key = source / "scripts/release-minisign.pub"
        secret = tmp / "test.key"
        legacy = ("-E",) if run(minisign, "-v").split()[-1].startswith("2.") else ()
        run(minisign, "-G", *legacy, "-W", "-s", secret, "-p", key)
        for path in (source, checkout):
            run("git", "init", "-q", path)
            for field in ("name", "email"):
                run("git", "-C", path, "config", f"user.{field}", "fixture")
        run("git", "-C", source, "add", ".")
        run("git", "-C", source, "commit", "-qm", "fixture")
        run("git", "-C", source, "tag", "-a", tag, "-m", "fixture")
        run("git", "-C", checkout, "fetch", "-q", "--depth", "1", source.as_uri(), tag)
        run("git", "-C", checkout, "checkout", "-q", "--detach", "FETCH_HEAD")
        assert run("git", "-C", checkout, "tag", "--list") == ""
        commit = run("git", "-C", checkout, "rev-parse", "HEAD")

        for tool in ("awk", "chmod", "cp", "dirname", "git", "grep", "ln", "mkdir", "mktemp", "readlink", "rm", "rmdir", "gzip", "wc"):
            (bin_dir / tool).symlink_to(shutil.which(tool))
        if simulate_macos:
            (bin_dir / "tar").symlink_to(shutil.which("bsdtar"))
            executable(bin_dir / "uname", '#!/bin/sh\ncase "$1" in -s) echo Darwin;; -m) echo arm64;; *) exit 1;; esac\n')
            # Linux cannot run Apple mv, but exercise the arguments and emulate its rename semantics.
            executable(bin_dir / "mv", f'#!{sys.executable}\nimport os, sys\nassert sys.argv[1] == "-fh"\nos.replace(*sys.argv[2:])\n')
            executable(bin_dir / "shasum", f'#!{sys.executable}\nimport hashlib, sys\nassert sys.argv[1:] == ["-a", "256"]\nprint(hashlib.sha256(sys.stdin.buffer.read()).hexdigest(), "*-", sep=" ")\n')
        else:
            for tool in ("mv", "tar", "uname"):
                (bin_dir / tool).symlink_to(shutil.which(tool))
            hash_tool = "sha256sum" if shutil.which("sha256sum") else "shasum"
            (bin_dir / hash_tool).symlink_to(shutil.which(hash_tool))
        verifier = bin_dir / "minisign"
        verifier.symlink_to(minisign)
        executable(bin_dir / "curl", f"#!{sys.executable}\n" + '''\
import os, pathlib, shutil, sys
args = sys.argv[1:]
assert args[0] == '--disable'
for flag in ('--proto', '--proto-redir'):
    assert args[args.index(flag) + 1] == '=https'
base = 'https://github.com/zerodice0/beardr/releases/download/v0.1.0/'
assert args[-1].startswith(base)
asset = pathlib.Path(os.environ['FIXTURE_ASSETS']) / args[-1][len(base):]
if os.environ.get('FIXTURE_FAILURE'):
    status, code = os.environ['FIXTURE_FAILURE'].split(':')
    print(status, end='')
    sys.exit(int(code))
if not asset.is_file():
    print('404', end='')
    sys.exit(22)
shutil.copyfile(asset, args[args.index('--output') + 1])
print('200', end='')
''')
        executable(bin_dir / "cc", "#!/bin/sh\nexit 0\n")
        executable(bin_dir / "pkg-config", '#!/bin/sh\n[ "$*" = "--exists openssl" ]\n')
        (bin_dir / "node").symlink_to(shutil.which("node"))
        cargo = bin_dir / "cargo"
        cargo_script = '''#!/bin/sh
set -eu
[ "$*" = "build --locked --release --target-dir $(pwd -P)/target -p beardr-gateway" ]
printf 'cargo relay=%s\\n' "${BEARDR_PUSH_RELAY_ORIGIN-<unset>}" >> "$FIXTURE_LOG"
mkdir -p target/release
printf 'source binary\\n' > target/release/beardr-gateway
chmod +x target/release/beardr-gateway
'''
        executable(cargo, cargo_script)
        executable(bin_dir / "npm", '''#!/bin/sh
set -eu
printf 'npm %s\\n' "$*" >> "$FIXTURE_LOG"
[ "$*" != 'ci --ignore-scripts' ] || exit 0
[ "$1 $2 $3 $4" = 'run build -- --outDir' ]
mkdir -p "$5"
printf 'source frontend\\n' > "$5/index.html"
''')
        log = tmp / "build.log"
        env = dict(os.environ, PATH=str(bin_dir), FIXTURE_ASSETS=str(assets), FIXTURE_LOG=str(log),
                   HOME=str(tmp / "home"), XDG_CONFIG_HOME=str(tmp / "config home"))
        env.pop("FIXTURE_FAILURE", None)
        env.pop("BEARDR_PUSH_RELAY_ORIGIN", None)
        relay_file = Path(env["XDG_CONFIG_HOME"]) / "beardr/push-relay-origin"
        no_relay = "Android app push will be disabled in this build."
        invalid_relay = "Invalid BEARDR_PUSH_RELAY_ORIGIN"
        unreadable_relay = "Cannot read BEARDR_PUSH_RELAY_ORIGIN"
        current = checkout / "target/beardr-install/current"
        archive = assets / name
        sums = assets / f"{name}.sha256"
        sig = assets / f"{name}.sha256.minisig"

        def package(marker):
            executable(payload / "beardr-gateway", marker)
            (payload / "frontend/dist/index.html").write_text(marker)
            with tarfile.open(archive, "w:gz") as tar:
                tar.add(payload / "beardr-gateway", arcname="beardr-gateway")
                tar.add(payload / "frontend", arcname="frontend")
            sums.write_text(f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {name}\n")

        def sign(version=tag, signed_target=target, signed_commit=commit):
            sig.unlink(missing_ok=True)
            comment = f"beardr version={version} target={signed_target} commit={signed_commit}"
            run(minisign, "-S", "-s", secret, "-t", comment, "-m", sums, "-x", sig, stdin=subprocess.DEVNULL)

        def check(label, message, *, ok=False, built=False, failure=None, relay_env=None, cargo_origin=None):
            old = os.readlink(current) if current.is_symlink() else None
            log.unlink(missing_ok=True)
            test_env = dict(env)
            if failure:
                test_env["FIXTURE_FAILURE"] = failure
            if relay_env is not None:
                test_env["BEARDR_PUSH_RELAY_ORIGIN"] = relay_env
            result = subprocess.run([checkout / "scripts/install-plugin.sh"], cwd=tmp, env=test_env,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=30)
            assert (result.returncode == 0) == ok and message in result.stdout, (label, result.returncode, result.stdout)
            assert log.is_file() == built, (label, result.stdout)
            assert (no_relay in result.stdout) == (built and cargo_origin is None), (label, result.stdout)
            if built:
                assert log.read_text().splitlines()[:2] == [
                    f"cargo relay={cargo_origin or '<unset>'}", "npm ci --ignore-scripts"
                ], log.read_text()
                assert (current / "frontend/dist/index.html").read_text() == "source frontend\n"
            if relay_env:
                assert relay_env not in result.stdout, (label, result.stdout)
            if cargo_origin:
                assert cargo_origin not in result.stdout, (label, result.stdout)
            if not ok:
                assert (os.readlink(current) if current.is_symlink() else None) == old, label
            assert not list(current.parent.glob("download.*")), label
            assert not (current.parent / ".install-lock").exists(), label
            print(f"PASS: {label}")

        package("release one")
        sign()
        check("valid release", "verified release", ok=True)
        previous = current.resolve()
        assert (current / "beardr-gateway").read_text() == "release one"
        assert (current / "frontend/dist/index.html").read_text() == "release one"
        package("release two")
        sign()
        check("replace complete bundle", "verified release", ok=True)
        assert current.resolve() != previous and (previous / "frontend/dist/index.html").read_text() == "release one"
        assert (current / "frontend/dist/index.html").read_text() == "release two"
        second = current.resolve()
        package("release three")
        sign()
        check("retain only the active and previous bundles", "verified release", ok=True)
        assert set(current.parent.glob("bundle.*")) == {current.resolve(), second}
        with archive.open("ab") as data:
            data.write(b"corrupted archive")
        check("checksum mismatch", "checksum does not match")
        package("signature fixture")
        sign()
        sums.write_text(sums.read_text().replace(name, "other.tar.gz"))
        check("invalid checksum signature", "signature verification failed")
        package("format fixture")
        valid_sum = sums.read_text()
        for label, bad in (("wrong archive name", valid_sum.replace(name, "other.tar.gz")),
                           ("multiple manifest lines", valid_sum * 2),
                           ("missing final newline", valid_sum.rstrip("\n"))):
            sums.write_text(bad)
            sign()
            check(label, "exactly one SHA-256 entry")
        package("identity fixture")
        for kwargs in (dict(version="v0.0.1"), dict(signed_target="other-platform"), dict(signed_commit="0" * 40)):
            sign(**kwargs)
            check(f"signed wrong {next(iter(kwargs))}", "does not match this checkout")
        sign()
        sig.unlink()
        check("release without signature", "signature is unavailable")
        sign()
        verifier.unlink()
        check("missing verifier", "Install minisign")
        verifier.symlink_to(minisign)
        pinned = checkout / "scripts/release-minisign.pub"
        pinned.write_text("BEARDR_RELEASE_PUBLIC_KEY_NOT_CONFIGURED\n")
        run("git", "-C", checkout, "commit", "-qam", "placeholder key")
        run("git", "-C", checkout, "tag", tag)
        check("placeholder key", "No release public key")
        run("git", "-C", checkout, "tag", "-d", tag)
        run("git", "-C", checkout, "reset", "--hard", commit)
        check("TLS failure is terminal", "Download failed", failure="000:60")
        check("HTTP server failure is terminal", "Download failed", failure="503:22")
        check("interrupted transfer is terminal", "Download failed", failure="200:56")
        check("post-response timeout is terminal", "Download failed", failure="200:28")
        for code in (5, 6, 7, 28):
            check(f"pre-response network failure {code}", "building from source", ok=True, built=True, failure=f"000:{code}")
        check("gone archive", "building from source", ok=True, built=True, failure="410:22")
        (checkout / "frontend/placeholder").write_text("local edit\n")
        check("modified tagged checkout", "No applicable clean release checkout", ok=True, built=True, failure="000:60")
        run("git", "-C", checkout, "restore", "frontend/placeholder")
        (checkout / "untracked").touch()
        check("untracked file in tagged checkout", "No applicable clean release checkout", ok=True, built=True, failure="000:60")
        (checkout / "untracked").unlink()
        archive.unlink()
        check("missing archive", "building from source", ok=True, built=True)
        cargo.unlink()
        check("missing source tool", "Install Rust and Cargo")
        executable(cargo, cargo_script)
        run("git", "-C", checkout, "commit", "--allow-empty", "-qm", "development commit")
        check("untagged development commit", "No applicable clean release checkout", ok=True, built=True, failure="000:60")
        check("missing relay warns and leaves Cargo env unset", no_relay, ok=True, built=True)
        first_relay = "https://relay.example.invalid"
        second_relay = "HTTPS://[2001:db8::1]:8443/"
        for origin in (first_relay, second_relay):
            check("relay passed from environment", "source build", ok=True, built=True,
                  relay_env=origin, cargo_origin=origin)
        relay_file.parent.mkdir(parents=True)
        relay_file.write_text(first_relay + "\n")
        check("relay passed from external file", "source build", ok=True, built=True, cargo_origin=first_relay)
        home_relay_file = Path(env["HOME"]) / ".config/beardr/push-relay-origin"
        home_relay_file.parent.mkdir(parents=True)
        home_relay_file.write_text(second_relay + "\n")
        xdg = env.pop("XDG_CONFIG_HOME")
        check("relay file falls back to HOME", "source build", ok=True, built=True, cargo_origin=second_relay)
        env["XDG_CONFIG_HOME"] = xdg
        check("environment takes precedence over file", "source build", ok=True, built=True,
              relay_env=second_relay, cargo_origin=second_relay)
        check("empty environment override warns and leaves Cargo env unset", no_relay, ok=True, built=True,
              relay_env="")
        relay_file.write_bytes(first_relay.encode() + b"\r\n")
        check("relay file accepts CRLF", "source build", ok=True, built=True, cargo_origin=first_relay)
        relay_file.write_bytes(first_relay.encode() + b"\r")
        check("relay file rejects CR-only line ending", invalid_relay)
        relay_file.write_text(first_relay + "\n\n")
        check("multiline relay file rejected", invalid_relay)
        relay_file.chmod(0)
        try:
            if not os.access(relay_file, os.R_OK):
                check("unreadable relay file rejected", unreadable_relay)
            else:
                print("SKIP: current user can read the relay file despite mode 000")
        finally:
            relay_file.chmod(0o600)
        relay_file.unlink()
        relay_file.symlink_to(home_relay_file)
        check("relay symlink to a regular file works", "source build", ok=True, built=True, cargo_origin=second_relay)
        relay_file.unlink()
        relay_file.symlink_to(tmp / "missing relay target")
        check("dangling relay symlink rejected", unreadable_relay)
        relay_file.unlink()
        relay_file.mkdir()
        check("relay directory rejected", "not a regular file")
        relay_file.rmdir()
        os.mkfifo(relay_file)
        check("relay FIFO rejected without blocking", "not a regular file")
        relay_file.unlink()
        for label, origin in (
            ("HTTP", "http://relay.example.invalid"),
            ("missing host", "https:///"),
            ("extra slash", "https:///relay.example.invalid"),
            ("path", first_relay + "/push"),
            ("credentials", "https://user@relay.example.invalid"),
            ("query", first_relay + "?"),
            ("fragment", first_relay + "#"),
            ("backslash", first_relay + "\\push"),
            ("invalid port", first_relay + ":65536"),
            ("invalid IPv6", "https://[2001:db8:::1]"),
            ("embedded newline", "https://relay.ex\nample.invalid"),
            ("trailing whitespace", first_relay + " "),
        ):
            check(f"relay origin rejects {label} before build", invalid_relay, relay_env=origin)


if __name__ == "__main__":
    main()
