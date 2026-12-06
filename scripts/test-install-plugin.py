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
    for name in ("git", "minisign"):
        if not shutil.which(name):
            sys.exit(f"Install {name} before running this test.")
    minisign = shutil.which("minisign")
    repo = Path(__file__).resolve().parents[1]
    os_name = {"Linux": "linux", "Darwin": "macos"}[platform.system()]
    cpu = platform.machine()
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

        for tool in ("awk", "chmod", "cmp", "cp", "dirname", "git", "grep", "ln", "mkdir", "mktemp", "mv", "readlink", "rm", "tar", "gzip", "uname"):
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
        executable(bin_dir / "node", "#!/bin/sh\nexit 0\n")
        cargo = bin_dir / "cargo"
        cargo_script = '''#!/bin/sh
set -eu
[ "$*" = "build --locked --release --target-dir $(pwd -P)/target -p beardr-gateway" ]
printf 'cargo\\n' >> "$FIXTURE_LOG"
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
        env = dict(os.environ, PATH=str(bin_dir), FIXTURE_ASSETS=str(assets), FIXTURE_LOG=str(log))
        env.pop("FIXTURE_FAILURE", None)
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

        def check(label, message, *, ok=False, built=False, failure=None):
            old = os.readlink(current) if current.is_symlink() else None
            log.unlink(missing_ok=True)
            test_env = dict(env, FIXTURE_FAILURE=failure) if failure else env
            result = subprocess.run([checkout / "scripts/install-plugin.sh"], cwd=tmp, env=test_env,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            assert (result.returncode == 0) == ok and message in result.stdout, (label, result.returncode, result.stdout)
            assert log.is_file() == built, (label, result.stdout)
            if built:
                assert log.read_text().splitlines()[:2] == ["cargo", "npm ci --ignore-scripts"], log.read_text()
                assert (current / "frontend/dist/index.html").read_text() == "source frontend\n"
            if not ok:
                assert (os.readlink(current) if current.is_symlink() else None) == old, label
            assert not list(current.parent.glob("download.*")), label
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
        with archive.open("ab") as data:
            data.write(b"corrupted archive")
        check("checksum mismatch", "checksum does not match")
        package("signature fixture")
        sign()
        sums.write_text(sums.read_text().replace(name, "other.tar.gz"))
        check("invalid checksum signature", "signature verification failed")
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
        valid_key = pinned.read_text()
        pinned.write_text("BEARDR_RELEASE_PUBLIC_KEY_NOT_CONFIGURED\n")
        check("placeholder key", "No release public key")
        pinned.write_text(valid_key)
        check("TLS failure is terminal", "Download failed", failure="000:60")
        check("HTTP server failure is terminal", "Download failed", failure="503:22")
        check("network unavailable", "building from source", ok=True, built=True, failure="000:6")
        archive.unlink()
        check("missing archive", "building from source", ok=True, built=True)
        cargo.unlink()
        check("missing source tool", "Install Rust and Cargo")
        executable(cargo, cargo_script)
        run("git", "-C", checkout, "commit", "--allow-empty", "-qm", "development commit")
        check("untagged development commit", "No applicable release tag", ok=True, built=True, failure="000:60")


if __name__ == "__main__":
    main()
