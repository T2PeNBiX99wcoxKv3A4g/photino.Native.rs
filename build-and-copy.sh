#!/usr/bin/env bash
# Builds the Rust native layer and copies the library into the configured projects.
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
# Usage: ./build-and-copy.sh [--debug] [config]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
config="$root/build-and-copy.config.json"
debug=false

while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug)
            debug=true
            shift
            ;;
        -h|--help)
            sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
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
    built="libphotino_native.dylib"
    deployed="Photino.Native.dylib"
else
    built="libphotino_native.so"
    deployed="Photino.Native.so"
fi

if $debug; then
    profile="debug"
    cargo_arguments=(build)
else
    profile="release"
    cargo_arguments=(build --release)
fi

echo "Building the native layer ($profile)..."
(cd "$root" && cargo "${cargo_arguments[@]}")

library="$root/target/$profile/$built"
if [[ ! -f "$library" ]]; then
    echo "Library not found: $library" >&2
    exit 1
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
while IFS=$'\t' read -r name path libs; do
    [[ -z "$name" ]] && continue

    # A target path in the config is relative to this repository, not to wherever the script was
    # started from.
    if [[ "$path" = /* ]]; then target="$path"; else target="$root/$path"; fi

    if [[ ! -d "$target" ]]; then
        echo "Skipping $name: $target does not exist" >&2
        continue
    fi

    directory="$target/$libs"
    mkdir -p "$directory"

    if [[ -f "$directory/$deployed" ]] && [[ "$(file_hash "$library")" = "$(file_hash "$directory/$deployed")" ]]; then
        echo "Up to date: $directory/$deployed"
        continue
    fi

    cp -f "$library" "$directory/$deployed"
    echo "Copied to $directory/$deployed"
done < <(node -e '
const fs = require("fs");
const config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
const fallback = config.libsDirectory || "Libs";

for (const target of config.targets || []) {
  const parts = [target.name || target.path, target.path, target.libsDirectory || fallback];
  process.stdout.write(parts.join("\t") + "\n");
}
' "$config")

echo "Done."
