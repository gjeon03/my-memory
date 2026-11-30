#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ]; then
  printf '%s\n' 'Run this script on macOS.' >&2
  exit 1
fi

macos_version=$(sw_vers -productVersion)
if [ "${macos_version%%.*}" -lt 15 ]; then
  printf 'Packaging requires macOS 15 or later (found %s).\n' "$macos_version" >&2
  exit 1
fi

architecture=$(uname -m)
if [ "$architecture" != arm64 ]; then
  printf 'Packaging requires Apple Silicon (arm64), found %s.\n' "$architecture" >&2
  exit 1
fi
target=aarch64-apple-darwin

cd "$(dirname "$0")/.."
project_dir=$(pwd -P)
dist="$project_dir/dist"
bundle_name='My Memory.app'
bundle_id=local.mymemory.app
executables='my-memory my-memory-cli my-memory-mcp'
notice=THIRD-PARTY-NOTICES.md
icon=MyMemory.icns
icon_source="$project_dir/resources/icons/my-memory.png"
licenses='rmcp-3.12.0-LICENSE.txt toml_edit-0.25.18-LICENSE-MIT.txt toml_writer-1.2.0-LICENSE-MIT.txt'
font_licenses='IBMPlexSansKR-LICENSE.txt IBMPlexMono-LICENSE.txt'
skill=skills/my-memory-setup/SKILL.md
llama_runtime=llama-b12774

validate_directory() {
  if [ -L "$1" ] || { [ -e "$1" ] && [ ! -d "$1" ]; }; then
    printf 'Not a regular directory: %s\n' "$1" >&2
    exit 1
  fi
}

validate_bundle() {
  destination=$1
  contents="$destination/Contents"
  macos="$contents/MacOS"
  resources="$contents/Resources"
  for directory in "$destination" "$contents" "$macos" "$resources" "$resources/licenses" "$resources/$llama_runtime" "$resources/skills" "$resources/skills/my-memory-setup"; do
    validate_directory "$directory"
  done

  for path in "$contents/Info.plist" "$resources/$icon" "$resources/$notice" "$resources/$llama_runtime/$notice" "$resources/$skill"; do
    validate_optional_file "$path"
  done
  for license in $licenses $font_licenses; do
    validate_optional_file "$resources/licenses/$license"
  done
  for name in $executables; do
    validate_optional_file "$macos/$name"
  done

  if [ -d "$destination" ]; then
    if [ ! -f "$contents/Info.plist" ] || [ ! -f "$macos/my-memory" ]; then
      printf 'Cannot update an unrecognized bundle: %s\n' "$destination" >&2
      exit 1
    fi
    if [ "$(plutil -extract CFBundleIdentifier raw -o - "$contents/Info.plist")" != "$bundle_id" ]; then
      printf 'Cannot replace a different application: %s\n' "$destination" >&2
      exit 1
    fi
  fi
}

validate_optional_file() {
  if [ -L "$1" ] || { [ -e "$1" ] && [ ! -f "$1" ]; }; then
    printf 'Not a regular file: %s\n' "$1" >&2
    exit 1
  fi
}

validate_destination() {
  validate_directory "$dist"
  validate_bundle "$dist/$bundle_name"
}

check_output_location() {
  if [ -L "$dist" ] || [ ! -d "$dist" ] ||
    [ "$(stat -f '%d:%i' "$dist")" != "$(stat -f '%d:%i' .)" ]; then
    printf 'The output directory changed during packaging: %s\n' "$dist" >&2
    exit 1
  fi
}

validate_destination
validate_optional_file "$icon_source"
cargo build --release --locked --bin my-memory --bin my-memory-cli --bin my-memory-mcp \
  --target "$target" --target-dir "$project_dir/target"
release="$project_dir/target/$target/release"
for name in $executables; do
  if [ "$(lipo -archs "$release/$name")" != "$architecture" ]; then
    printf 'Expected a release executable for the local architecture: %s\n' "$release/$name" >&2
    exit 1
  fi
done
package_id=$(cargo pkgid --locked)
version=${package_id##*#}
version=${version##*@}
bundle_version=${version%%[-+]*}

# Keep the lock outside dist so replacing dist cannot bypass it.
lock="$project_dir/target/.my-memory-bundle.lock"
exec 9>> "$lock"
if ! lockf -s -t 5 9; then
  printf 'Cannot acquire the bundle lock: %s\n' "$lock" >&2
  exit 1
fi

validate_destination
mkdir -p "$dist"
cd -P "$dist"
check_output_location

# Relative paths keep staging and cleanup in the directory we opened.
bundle="./$bundle_name"
staging_dir=$(mktemp -d ./.my-memory.XXXXXX)
staged_bundle="$staging_dir/$bundle_name"
staged_info="$staged_bundle/Contents/Info.plist"
staged_macos="$staged_bundle/Contents/MacOS"
staged_resources="$staged_bundle/Contents/Resources"
original_identity=''

cleanup() {
  rm -rf "$staging_dir"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

if [ -d "$bundle" ]; then
  original_identity=$(stat -f '%d:%i' "$bundle")
  ditto "$bundle" "$staged_bundle"
  validate_bundle "$staged_bundle"
fi

mkdir -p "$staged_macos" "$staged_resources/licenses" "$staged_resources/skills/my-memory-setup"
for name in $executables; do
  install -m 755 "$release/$name" "$staging_dir/$name"
  mv -f "$staging_dir/$name" "$staged_macos/$name"
done
install -m 644 "$project_dir/docs/$notice" "$staging_dir/$notice"
mv -f "$staging_dir/$notice" "$staged_resources/$notice"
for license in $licenses; do
  install -m 644 "$project_dir/docs/licenses/$license" "$staging_dir/$license"
  mv -f "$staging_dir/$license" "$staged_resources/licenses/$license"
done
for license in $font_licenses; do
  install -m 644 "$project_dir/resources/fonts/$license" "$staging_dir/$license"
  mv -f "$staging_dir/$license" "$staged_resources/licenses/$license"
done
install -m 644 "$project_dir/resources/$skill" "$staging_dir/SKILL.md"
mv -f "$staging_dir/SKILL.md" "$staged_resources/$skill"

iconset="$staging_dir/MyMemory.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$icon_source" \
    --out "$iconset/icon_${size}x${size}.png" >/dev/null
  retina_size=$((size * 2))
  sips -z "$retina_size" "$retina_size" "$icon_source" \
    --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$staging_dir/$icon"
mv -f "$staging_dir/$icon" "$staged_resources/$icon"

"$project_dir/scripts/provision-llama-macos.sh" "$staged_resources" >/dev/null

cat > "$staging_dir/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>ko</string>
  <key>CFBundleDisplayName</key>
  <string>My Memory</string>
  <key>CFBundleExecutable</key>
  <string>my-memory</string>
  <key>CFBundleIdentifier</key>
  <string>$bundle_id</string>
  <key>CFBundleIconFile</key>
  <string>$icon</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>My Memory</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$bundle_version</string>
  <key>CFBundleVersion</key>
  <string>$bundle_version</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF
plutil -lint "$staging_dir/Info.plist" >/dev/null
mv -f "$staging_dir/Info.plist" "$staged_info"
validate_bundle "$staged_bundle"

# Directory exchange commits the complete bundle while preserving any copied assets.
cc -x c -o "$staging_dir/deploy" - <<'EOF'
#include <stdio.h>

int main(int argc, char **argv) {
    if (argc != 4) {
        return 1;
    }
    unsigned int flags = argv[3][0] == '1' ? RENAME_SWAP : RENAME_EXCL;
    if (renamex_np(argv[1], argv[2], flags) == -1) {
        perror("Cannot deploy the staged bundle");
        return 1;
    }
    return 0;
}
EOF

validate_destination
check_output_location
replace=0
if [ -n "$original_identity" ]; then
  if [ ! -d "$bundle" ] || [ "$(stat -f '%d:%i' "$bundle")" != "$original_identity" ]; then
    printf 'The bundle destination changed during packaging: %s\n' "$bundle" >&2
    exit 1
  fi
  replace=1
fi
"$staging_dir/deploy" "$staged_bundle" "$bundle" "$replace"

printf '%s\n' "$dist/$bundle_name"
