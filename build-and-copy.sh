#!/usr/bin/env bash
# Builds the Rust native layer and copies the libraries into the configured projects.
#
# Create build-and-copy.config.json (git-ignored) from build-and-copy.config.example.json:
#
#     {
#       "libsDirectory": "Libs",
#       "targets": [
#         { "name": "MyApp", "path": "../MyApp/MyApp" }
#       ]
#     }
#
# Every target gets every platform's library that can be found here, under the name Photino.NET
# loads: Photino.Native.dll (Windows), .so (Linux) and .dylib (macOS). A platform's library comes
# from the build just made here when it is this host, otherwise from a cross build under
# target/<triple>/, and otherwise from the copy another target already carries — so a library built
# on its own platform, or downloaded from CI, is shared by dropping it into one target once.
#
# Usage: ./build-and-copy.sh [--debug] [--skip-build] [--dry-run] [config]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
config="$root/build-and-copy.config.json"
debug=false
skip_build=false
dry_run=false

while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug)
            debug=true
            shift
            ;;
        --skip-build)
            skip_build=true
            shift
            ;;
        --dry-run)
            dry_run=true
            shift
            ;;
        -h|--help)
            sed -n '2,18p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            config="$1"
            shift
            ;;
    esac
done

if [[ ! -f "$config" ]]; then
    echo "Config not found: $config. Copy build-and-copy.config.example.json to build-and-copy.config.json and edit it." >&2
    exit 1
fi

if [[ "$(uname -s)" == "Darwin" ]]; then
    host_platform="macOS"
else
    host_platform="Linux"
fi

if $debug; then
    profile="debug"
    cargo_arguments=(build)
else
    profile="release"
    cargo_arguments=(build --release)
fi

if ! $skip_build; then
    echo "Building the native layer ($profile)..."
    (cd "$root" && cargo "${cargo_arguments[@]}")
fi

# cmp is not installed in every bash (Git Bash and MSYS2, for one), so the comparison is a hash:
# sha256sum, then the macOS shasum, then POSIX cksum.
file_hash() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"
    elif command -v shasum >/dev/null 2>&1; then shasum -a 256 < "$1"
    else cksum < "$1"
    fi
}

# The config is read with node, which every checkout using this script already has for the bridge.
target_names=()
target_dirs=()
while IFS=$'\t' read -r name path libs; do
    [[ -z "$name" ]] && continue

    # A target path in the config is relative to this repository, not to wherever the script was
    # started from.
    if [[ "$path" = /* ]]; then target="$path"; else target="$root/$path"; fi

    if [[ ! -d "$target" ]]; then
        echo "Skipping $name: $target does not exist" >&2
        continue
    fi

    target_names+=("$name")
    target_dirs+=("$target/$libs")
done < <(node -e '
const fs = require("fs");
const config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
const fallback = config.libsDirectory || "Libs";

for (const target of config.targets || []) {
  const parts = [target.name || target.path, target.path, target.libsDirectory || fallback];
  process.stdout.write(parts.join("\t") + "\n");
}
' "$config")

missing=()

for platform in "Windows:photino_native.dll:Photino.Native.dll" \
                "Linux:libphotino_native.so:Photino.Native.so" \
                "macOS:libphotino_native.dylib:Photino.Native.dylib"; do
    IFS=: read -r name built deployed <<< "$platform"

    candidates=()

    # What was just built always wins for this host: it is the only source guaranteed to match the
    # tree, and a copy made a minute ago must not shadow it.
    if [[ "$name" == "$host_platform" && -f "$root/target/$profile/$built" ]]; then
        candidates+=("$root/target/$profile/$built")
    fi

    if [[ "$name" == "$host_platform" ]]; then
        if [[ ${#candidates[@]} -eq 0 ]]; then
            echo "Library not found: $root/target/$profile/$built" >&2
            exit 1
        fi

        source_file="${candidates[0]}"
    else
        # A cross build for another platform, such as a Linux .so made on a Windows host.
        for triple in "$root"/target/*/; do
            [[ -f "$triple$profile/$built" ]] && candidates+=("$triple$profile/$built")
        done

        # A copy another target already carries, which is how a library built on its own platform,
        # or downloaded from CI, is shared with the rest.
        for directory in "${target_dirs[@]}"; do
            [[ -f "$directory/$deployed" ]] && candidates+=("$directory/$deployed")
        done

        if [[ ${#candidates[@]} -eq 0 ]]; then
            echo "No $name library to copy: build it on that platform, or put $deployed in one target's Libs folder." >&2
            missing+=("$name")
            continue
        fi

        # The newest file is the most recently built or placed one; identical copies tie harmlessly.
        source_file="${candidates[0]}"
        for candidate in "${candidates[@]:1}"; do
            [[ "$candidate" -nt "$source_file" ]] && source_file="$candidate"
        done
    fi

    source_hash="$(file_hash "$source_file")"

    for directory in "${target_dirs[@]}"; do
        mkdir -p "$directory"

        if [[ -f "$directory/$deployed" ]] && [[ "$(file_hash "$directory/$deployed")" = "$source_hash" ]]; then
            echo "Up to date: $directory/$deployed"
            continue
        fi

        if $dry_run; then
            echo "Would copy $name to $directory/$deployed (from $source_file)"
        else
            cp -f "$source_file" "$directory/$deployed"
            echo "Copied $name to $directory/$deployed"
        fi
    done
done

if [[ ${#missing[@]} -gt 0 ]]; then
    echo "Missing platforms: ${missing[*]}"
fi

echo "Done."
