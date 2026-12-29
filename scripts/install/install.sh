#!/bin/sh
# Install an `h-agent` binary into a directory on your PATH from a local file
# or an http(s) release artifact.
#
#   sh scripts/install/install.sh                          # copy target/release/h-agent
#   sh scripts/install/install.sh --source dist/h-agent
#   sh scripts/install/install.sh --url https://example/h-agent-linux-amd64 --sha256 <hex>
#   sh scripts/install/install.sh --add-to-path            # append to ~/.profile once
#
# --url requires --sha256 (64 hex characters) and verifies the download with
# curl or wget before touching the install prefix. --source and --url are
# mutually exclusive. Exits 0 when the installed copy answers --version, 1 otherwise.

set -eu

source_path=""
url=""
sha256=""
prefix=""
add_to_path=0
force=0
temp_file=""

cleanup() {
    if [ -n "$temp_file" ] && [ -f "$temp_file" ]; then
        rm -f "$temp_file"
    fi
}
trap cleanup EXIT HUP INT TERM

while [ $# -gt 0 ]; do
    case "$1" in
        --source) source_path="${2:?--source needs a path}"; shift 2 ;;
        --url) url="${2:?--url needs a URL}"; shift 2 ;;
        --sha256) sha256="${2:?--sha256 needs 64 hex characters}"; shift 2 ;;
        --prefix) prefix="${2:?--prefix needs a path}"; shift 2 ;;
        --add-to-path) add_to_path=1; shift ;;
        --force) force=1; shift ;;
        -h|--help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "install: unknown argument $1" >&2; exit 2 ;;
    esac
done

if [ -n "$source_path" ] && [ -n "$url" ]; then
    echo "install: pass either --source or --url, not both" >&2
    exit 2
fi

if [ -n "$url" ]; then
    case "$url" in
        http://*|https://*) ;;
        *) echo "install: --url must be an http:// or https:// URL" >&2; exit 2 ;;
    esac
    if [ -z "$sha256" ]; then
        echo "install: --url requires --sha256 <64 hex characters>" >&2
        exit 2
    fi
    sha256=$(printf '%s' "$sha256" | tr 'A-F' 'a-f')
    case "$sha256" in
        ""|*[!0-9a-f]*) echo "install: --sha256 must be 64 hex characters" >&2; exit 2 ;;
    esac
    if [ "${#sha256}" -ne 64 ]; then
        echo "install: --sha256 must be 64 hex characters" >&2
        exit 2
    fi
    temp_file=$(mktemp "${TMPDIR:-/tmp}/h-agent-install.XXXXXX")
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url" -o "$temp_file" || { echo "install: download failed: $url" >&2; exit 1; }
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$temp_file" "$url" || { echo "install: download failed: $url" >&2; exit 1; }
    else
        echo "install: --url needs curl or wget" >&2
        exit 1
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        actual=$(sha256sum "$temp_file" | awk '{print $1}')
    elif command -v shasum >/dev/null 2>&1; then
        actual=$(shasum -a 256 "$temp_file" | awk '{print $1}')
    else
        echo "install: --url needs sha256sum or shasum" >&2
        exit 1
    fi
    actual=$(printf '%s' "$actual" | tr 'A-F' 'a-f')
    if [ "$actual" != "$sha256" ]; then
        echo "install: SHA-256 mismatch for $url (expected $sha256, got $actual)" >&2
        exit 1
    fi
    chmod 700 "$temp_file"
    source_path="$temp_file"
fi

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

if [ -z "$source_path" ]; then
    for candidate in "$here/../target/release/h-agent" "$here/../bin/h-agent"; do
        if [ -f "$candidate" ]; then
            source_path=$candidate
            break
        fi
    done
fi
if [ -z "$source_path" ] || [ ! -f "$source_path" ]; then
    echo "install: no h-agent binary found; build one with 'cargo build --release' or pass --source" >&2
    exit 1
fi

# Read the version before touching anything, so a wrong file fails here.
source_version=$("$source_path" --version 2>&1 | head -n 1)
case "$source_version" in
    h-agent\ *) ;;
    *) echo "install: $source_path does not look like h-agent: '$source_version'" >&2; exit 1 ;;
esac

if [ -z "$prefix" ]; then
    prefix="${HOME}/.local/bin"
fi
mkdir -p "$prefix"
target="$prefix/h-agent"

if [ -e "$target" ] && [ "$force" -eq 0 ]; then
    # A running binary can be replaced on Unix; the flag exists anyway so the
    # two installers behave the same and an operator who wants a clean run can
    # ask for it.
    :
fi

cp "$source_path" "$target"
chmod 755 "$target"

installed_version=$("$target" --version 2>&1 | head -n 1)
if [ "$installed_version" != "$source_version" ]; then
    echo "install: installed copy reports '$installed_version', expected '$source_version'" >&2
    exit 1
fi

echo "source:    $source_path"
echo "version:   $source_version"
echo "installed: $target"

case ":${PATH}:" in
    *":${prefix}:"*) echo "path:      already on PATH" ;;
    *)
        if [ "$add_to_path" -eq 1 ]; then
            profile="${HOME}/.profile"
            touch "$profile"
            if ! grep -F "h-agent install: $prefix" "$profile" >/dev/null 2>&1; then
                # Idempotent: the marker makes a second run a no-op, so nobody
                # ends up with the same directory prepended five times.
                printf '\n# h-agent install: %s\nexport PATH="%s:$PATH"\n' "$prefix" "$prefix" >>"$profile"
                echo "path:      appended $prefix to $profile (new shells only)"
            else
                echo "path:      $profile already exports $prefix"
            fi
        else
            echo "path:      not on PATH; add this to your shell profile:"
            echo "           export PATH=\"$prefix:\$PATH\""
        fi
        ;;
esac

echo ""
echo "next: h-agent doctor"