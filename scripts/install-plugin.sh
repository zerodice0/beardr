#!/bin/sh
set -eu
umask 077
export LC_ALL=C
unset CDPATH TAR_OPTIONS

fail() { printf 'beardr: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "$2"; }

cd "$(dirname "$0")/.."
root=$(pwd -P)
version=$(awk '/^[[:blank:]]*\[/ {exit}
    /^[[:blank:]]*version[[:blank:]]*=/ {split($0, fields, "\""); print fields[2]}' herdr-plugin.toml)
printf '%s\n' "$version" | awk '/^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/ {valid++} END {exit !(NR == 1 && valid == 1)}' ||
    fail 'herdr-plugin.toml must declare one numeric X.Y.Z version.'
tag=v$version

case $(uname -s) in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) fail 'Only Linux and macOS plugin hosts are supported.' ;;
esac
case $(uname -m) in
    x86_64|amd64) cpu=x86_64 ;;
    aarch64|arm64) if [ "$os" = linux ]; then cpu=aarch64; else cpu=arm64; fi ;;
    *) cpu=unsupported ;;
esac
target=$os-$cpu

# herdr 0.9.5 fetches the requested ref into FETCH_HEAD and checks out that
# commit detached. With --depth 1, it may never create refs/tags/<tag>.
head=
is_release() {
    [ -e .git ] || return 1
    need git 'Install Git to identify the checked-out plugin revision.'
    head=$(git rev-parse --verify HEAD) || fail 'Cannot determine the checked-out Git commit.'
    changes=$(git status --porcelain --untracked-files=normal) || fail 'Cannot inspect the Git working tree.'
    [ -z "$changes" ] || return 1
    if [ "$(git rev-parse --verify --quiet 'FETCH_HEAD^{commit}')" = "$head" ]; then
        fetch_head=$(git rev-parse --git-path FETCH_HEAD) || fail 'Cannot locate FETCH_HEAD.'
        if awk -F '\t' -v tag="$tag" '$2 == "" && index($3, "tag \047" tag "\047 of ") == 1 {found=1} END {exit !found}' "$fetch_head"; then
            return 0
        fi
    fi
    [ "$(git rev-parse --verify --quiet "refs/tags/$tag^{commit}")" = "$head" ]
}

install_dir=$root/target/beardr-install
mkdir -p "$install_dir"
lock=$install_dir/.install-lock
mkdir "$lock" || fail 'Another install is in progress. If it was interrupted, remove .install-lock only after confirming no installer is running.'
stage=
downloads=
cleanup() {
    if [ -n "$downloads" ]; then rm -rf "$downloads"; fi
    # Once the rename succeeds, even a signal must not remove the live bundle.
    if [ -n "$stage" ] && [ "$(readlink "$install_dir/current" 2>/dev/null || :)" != "${stage##*/}" ]; then
        rm -rf "$stage"
    fi
    rmdir "$lock"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

# Returns 10 for a missing file or a failure to reach the server. Protocol,
# certificate, HTTP permission/server, and local I/O errors are hard failures.
fetch() {
    url=$1
    output=$2
    code=0
    http=$(curl --disable --proto '=https' --proto-redir '=https' --location --max-redirs 5 \
        --silent --show-error --fail --connect-timeout 10 --max-time 300 \
        --output "$output" --write-out '%{http_code}' "$url") || code=$?
    case $code:$http in
        0:200) return 0 ;;
        22:404|22:410|5:000|6:000|7:000|28:000) return 10 ;;
        *) fail "Download failed (curl $code, HTTP $http): $url" ;;
    esac
}

# Return without installing only when the archive itself is unavailable.
# Once it exists, missing metadata and any verification error stop installation.
get_release() {
    need curl 'Install curl with HTTPS support, then retry the plugin installation.'
    downloads=$(mktemp -d "$install_dir/download.XXXXXXXX") || fail 'Cannot create a private download directory.'
    archive=beardr-gateway-$tag-$target.tar.gz
    base=https://github.com/zerodice0/beardr/releases/download/$tag
    fetch "$base/$archive" "$downloads/$archive" || return 1
    need minisign 'Install minisign from your OS package manager (for example apt install minisign or brew install minisign), then retry. No files were installed.'
    public_key=$root/scripts/release-minisign.pub
    if [ ! -s "$public_key" ] || grep -qx 'BEARDR_RELEASE_PUBLIC_KEY_NOT_CONFIGURED' "$public_key"; then
        fail 'No release public key is configured in this checkout. Use a published tag with a pinned public key.'
    fi
    fetch "$base/$archive.sha256" "$downloads/$archive.sha256" || fail 'Release checksum is unavailable; refusing to install.'
    fetch "$base/$archive.sha256.minisig" "$downloads/$archive.sha256.minisig" || fail 'Release signature is unavailable; refusing to install.'
    comment=$(minisign -VQ -p "$public_key" -m "$downloads/$archive.sha256" \
        -x "$downloads/$archive.sha256.minisig") || fail 'Release signature verification failed; refusing to install.'
    [ "$comment" = "beardr version=$tag target=$target commit=$head" ] ||
        fail 'Signed release version, platform, or commit does not match this checkout; refusing to install.'
    lines=$(wc -l < "$downloads/$archive.sha256") || fail 'Cannot read the signed checksum.'
    [ "$lines" -eq 1 ] || fail 'Signed checksum must contain exactly one SHA-256 entry for this archive.'
    expected=$(awk -v file="$archive" '
        NR == 1 && substr($0,65) == "  " file && substr($0,1,64) ~ /^[0-9a-f]+$/ {hash=substr($0,1,64)}
        END {if (NR != 1 || length(hash) != 64) exit 1; print hash}
    ' "$downloads/$archive.sha256") || fail 'Signed checksum must contain exactly one SHA-256 entry for this archive.'
    if command -v sha256sum >/dev/null 2>&1; then
        actual=$(sha256sum < "$downloads/$archive") || fail 'Cannot hash the release archive.'
    elif command -v shasum >/dev/null 2>&1; then
        actual=$(shasum -a 256 < "$downloads/$archive") || fail 'Cannot hash the release archive.'
    else
        fail 'Install sha256sum (GNU coreutils) or shasum, then retry.'
    fi
    actual=$(printf '%s\n' "$actual" | awk 'NR == 1 {print $1}')
    [ "$actual" = "$expected" ] || fail 'Release checksum does not match; refusing to install.'
    need tar 'Install tar with gzip support, then retry.'
    stage=$(mktemp -d "$install_dir/bundle.XXXXXXXX") || fail 'Cannot stage the verified bundle.'
    tar --no-same-owner --no-same-permissions -xzf "$downloads/$archive" -C "$stage" || fail 'Cannot unpack the verified release archive.'
}

read_relay_origin() {
    config_home=${XDG_CONFIG_HOME:-${HOME:+$HOME/.config}}
    relay_file=${config_home:+$config_home/beardr/push-relay-origin}
    node - "$relay_file" <<'JS'
const fs = require("node:fs");
const name = "BEARDR_PUSH_RELAY_ORIGIN";
const file = process.argv[2];
let value = process.env[name];
let source = name;
if (value === undefined && file) {
    source = file;
    try {
        // A missing path is optional, but a dangling symlink is a configuration error.
        const entry = fs.lstatSync(file, { throwIfNoEntry: false });
        if (entry) {
            const target = entry.isSymbolicLink() ? fs.statSync(file) : entry;
            if (!target.isFile()) throw new Error("not a regular file");
            // Do not block if the path is replaced by a FIFO before open.
            const fd = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NONBLOCK);
            try {
                if (!fs.fstatSync(fd).isFile()) throw new Error("not a regular file");
                value = fs.readFileSync(fd, "utf8").replace(/\r?\n$/, "");
            } finally {
                fs.closeSync(fd);
            }
        }
    } catch (error) {
        console.error(`beardr: Cannot read ${name} from ${file} (${error.code || error.message}).`);
        process.exit(1);
    }
}
if (value) {
    // URL parses the host and port, but also normalizes inputs the relay rejects.
    if (!/^https:\/\/[^/\\@?#]+\/?$/i.test(value) || /[\s\p{Cc}]/u.test(value) || !URL.parse(value)) {
        console.error(`beardr: Invalid ${name} (${source}). Use an HTTPS origin with no path, credentials, query, or fragment.`);
        process.exit(1);
    }
    process.stdout.write(value);
}
JS
}

build_source() {
    need cargo 'Install Rust and Cargo (stable) to build the plugin from source.'
    need node 'Install Node.js 22.12 or newer and npm to build the frontend from source.'
    need npm 'Install npm to build the frontend from source.'
    need cc 'Install a C compiler (for example build-essential on Debian/Ubuntu or Xcode Command Line Tools on macOS).'
    node -e 'const [major, minor] = process.versions.node.split(".").map(Number); process.exit(major > 22 || (major === 22 && minor >= 12) ? 0 : 1);' ||
        fail 'Install Node.js 22.12 or newer to build the frontend from source.'
    relay_origin=$(read_relay_origin) || exit 1
    if [ -z "$relay_origin" ]; then
        printf '%s\n' 'beardr: BEARDR_PUSH_RELAY_ORIGIN is not set; Android app push will be disabled in this build.' >&2
    fi
    if [ "$os" = linux ] && [ -z "${OPENSSL_DIR:-}" ] &&
        [ -z "${OPENSSL_LIB_DIR:-}${OPENSSL_INCLUDE_DIR:-}" ]; then
        need pkg-config 'Install pkg-config and the OpenSSL development headers (for example libssl-dev on Debian/Ubuntu).'
        pkg-config --exists openssl || fail 'Install the OpenSSL development headers (for example libssl-dev on Debian/Ubuntu).'
    fi
    stage=$(mktemp -d "$install_dir/bundle.XXXXXXXX") || fail 'Cannot stage the source build.'
    (
        if [ -n "$relay_origin" ]; then
            export BEARDR_PUSH_RELAY_ORIGIN="$relay_origin"
        else
            unset BEARDR_PUSH_RELAY_ORIGIN
        fi
        cargo build --locked --release --target-dir "$root/target" -p beardr-gateway
    ) || fail 'Gateway build failed. Check the Cargo error and install the OpenSSL development headers if needed (for example brew install openssl@3 on macOS).'
    cp "$root/target/release/beardr-gateway" "$stage/beardr-gateway" || fail 'Cannot stage the built gateway.'
    (cd frontend && npm ci --ignore-scripts && npm run build -- --outDir "$stage/frontend/dist") ||
        fail 'Frontend build failed. Check npm output and Node.js version.'
}

if is_release && [ "$cpu" != unsupported ]; then
    if get_release; then
        method='verified release'
    else
        printf '%s\n' 'beardr: Release archive is unavailable; building from source.' >&2
        build_source
        method='source build'
    fi
else
    printf '%s\n' 'beardr: No applicable clean release checkout or target; building from source.' >&2
    build_source
    method='source build'
fi

[ -f "$stage/beardr-gateway" ] && [ -x "$stage/beardr-gateway" ] &&
    [ -f "$stage/frontend/dist/index.html" ] || fail 'Bundle is missing the executable or frontend index.'
# Both paths are on the same filesystem. Darwin mv -h and GNU mv -T
# replace the symlink itself with rename, not the directory it points to.
if [ -e "$install_dir/current" ] && [ ! -L "$install_dir/current" ]; then
    fail 'The current bundle pointer is not a symlink; refusing to overwrite it.'
fi
previous=$(readlink "$install_dir/current" 2>/dev/null || :)
active=${stage##*/}
ln -s "$active" "$stage/.activate"
case $os in
    linux) mv -fT "$stage/.activate" "$install_dir/current" ;;
    macos) mv -fh "$stage/.activate" "$install_dir/current" ;;
esac
stage=
for bundle in "$install_dir"/bundle.????????; do
    [ -d "$bundle" ] || continue
    case ${bundle##*/} in
        "$active"|"$previous") ;;
        *) rm -rf "$bundle" || printf 'beardr: Could not remove retired bundle: %s\n' "$bundle" >&2 ;;
    esac
done
printf 'beardr: Installed %s (%s, %s). Run this in a terminal on your PC while herdr is running to open beardr: Phone setup in herdr:\nherdr plugin action invoke phone --plugin io.github.zerodice0.beardr\n' "$tag" "$target" "$method"
