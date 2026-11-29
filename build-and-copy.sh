#!/usr/bin/env bash
# Downloads the released native libraries and copies them into the configured projects.
#
# The GitHub release is the source: the release workflow builds Photino.Native.dll (Windows), .so
# (Linux) and .dylib (macOS) for every tag, so a checkout needs neither a Rust toolchain nor a local
# build. The files are fetched first and copied afterwards, which keeps every target on one release.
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
# Every target gets every platform's library, under the name Photino.NET loads: Photino.Native.dll,
# .so and .dylib.
#
# Usage: ./build-and-copy.sh [--tag TAG] [--repository OWNER/REPO] [--cache-dir DIR]
#                            [--skip-download] [--build [--debug]] [--dry-run] [config]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
config="$root/build-and-copy.config.json"
tag="latest"
repository=""
cache_dir=""
skip_download=false
build=false
debug=false
dry_run=false

while [[ $# -gt 0 ]]; do
    case "$1" in
        --tag)
            tag="$2"
            shift 2
            ;;
        --repository)
            repository="$2"
            shift 2
            ;;
        --cache-dir)
            cache_dir="$2"
            shift 2
            ;;
        --skip-download)
            skip_download=true
            shift
            ;;
        --build)
            build=true
            shift
            ;;
        --debug)
            debug=true
            shift
            ;;
        --dry-run)
            dry_run=true
            shift
            ;;
        -h|--help)
            sed -n '2,19p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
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

if [[ -z "$repository" ]]; then
    origin="$(git -C "$root" remote get-url origin 2>/dev/null || true)"
    repository="$(printf '%s' "$origin" | sed -E 's#.*github\.com[:/]([^/]+)/([^/]+?)(\.git)?/?$#\1/\2#')"

    if [[ -z "$repository" || "$repository" == "$origin" ]]; then
        echo "Could not work out the repository from the origin remote. Pass --repository owner/repo." >&2
        exit 1
    fi
fi

if [[ -z "$cache_dir" ]]; then
    cache_dir="$root/.cache/release/$tag"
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

if $build; then
    echo "Building the native layer ($profile)..."
    (cd "$root" && cargo "${cargo_arguments[@]}")
fi

if [[ "$tag" == "latest" ]]; then
    release_base="https://github.com/$repository/releases/latest/download"
else
    release_base="https://github.com/$repository/releases/download/$tag"
fi

$dry_run || mkdir -p "$cache_dir"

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

# Phase one: get every platform's file. A local build wins for the host, the release supplies the
# rest, and --skip-download reuses whatever the cache already holds.
source_names=()
source_files=()
missing=()

for platform in "Windows:photino_native.dll:Photino.Native.dll" \
                "Linux:libphotino_native.so:Photino.Native.so" \
                "macOS:libphotino_native.dylib:Photino.Native.dylib"; do
    IFS=: read -r name built deployed <<< "$platform"

    if $build && [[ "$name" == "$host_platform" ]]; then
        source_file="$root/target/$profile/$built"

        if [[ ! -f "$source_file" ]]; then
            echo "Library not found: $source_file" >&2
            exit 1
        fi

        source_names+=("$name")
        source_files+=("$source_file")
        continue
    fi

    cached="$cache_dir/$deployed"

    if ! $skip_download && [[ ! -f "$cached" ]]; then
        if $dry_run; then
            echo "Would fetch $deployed from $repository ($tag)"
            continue
        fi

        echo "Fetching $deployed from $repository ($tag)..."

        if ! curl -fL --retry 3 --silent --show-error -o "$cached" "$release_base/$deployed"; then
            rm -f "$cached"
            echo "No $name library in that release: $release_base/$deployed" >&2
            missing+=("$name")
            continue
        fi
    fi

    if [[ ! -f "$cached" ]]; then
        echo "No $name library in $cache_dir" >&2
        missing+=("$name")
        continue
    fi

    source_names+=("$name")
    source_files+=("$cached")
done

# Phase two: give every target the same files.
for index in "${!source_names[@]}"; do
    name="${source_names[$index]}"
    deployed="Photino.Native.${source_files[$index]##*.}"
    source_hash="$(file_hash "${source_files[$index]}")"

    for directory in "${target_dirs[@]}"; do
        $dry_run || mkdir -p "$directory"

        if [[ -f "$directory/$deployed" ]] && [[ "$(file_hash "$directory/$deployed")" = "$source_hash" ]]; then
            echo "Up to date: $directory/$deployed"
            continue
        fi

        if $dry_run; then
            echo "Would copy $name to $directory/$deployed (from ${source_files[$index]})"
        else
            cp -f "${source_files[$index]}" "$directory/$deployed"
            echo "Copied $name to $directory/$deployed"
        fi
    done
done

if [[ ${#missing[@]} -gt 0 ]]; then
    echo "Missing platforms: ${missing[*]}"
fi

echo "Done."
