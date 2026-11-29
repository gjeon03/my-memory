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

validate_destination() {
  destination="$dist/$bundle_name"
  for directory in "$dist" "$destination" "$destination/Contents" "$destination/Contents/MacOS" "$destination/Contents/Resources"; do
    if [ -L "$directory" ] || { [ -e "$directory" ] && [ ! -d "$directory" ]; }; then
      printf 'Not a regular directory: %s\n' "$directory" >&2
      exit 1
    fi
  done

  if [ -d "$destination" ]; then
    for path in "$destination/Contents/Info.plist" "$destination/Contents/MacOS/my-memory"; do
      if [ -L "$path" ] || [ ! -f "$path" ]; then
        printf 'Cannot update an unrecognized bundle: %s\n' "$destination" >&2
        exit 1
      fi
    done
    if [ "$(plutil -extract CFBundleIdentifier raw -o - "$destination/Contents/Info.plist")" != "$bundle_id" ]; then
      printf 'Cannot replace a different application: %s\n' "$destination" >&2
      exit 1
    fi
  fi
}

check_output_location() {
  if [ -L "$dist" ] || [ ! -d "$dist" ] ||
    [ "$(stat -f '%d:%i' "$dist")" != "$(stat -f '%d:%i' .)" ]; then
    printf 'The output directory changed during packaging: %s\n' "$dist" >&2
    exit 1
  fi
}

validate_destination
cargo build --release --locked --bin my-memory --target "$target" --target-dir "$project_dir/target"
binary="$project_dir/target/$target/release/my-memory"
if [ "$(lipo -archs "$binary")" != "$architecture" ]; then
  printf 'Expected a release executable for the local architecture: %s\n' "$binary" >&2
  exit 1
fi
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
staged_executable="$staged_bundle/Contents/MacOS/my-memory"

cleanup() {
  rm -rf "$staging_dir"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

mkdir -p "$staged_bundle/Contents/MacOS"
install -m 755 "$binary" "$staged_executable"
cat > "$staged_info" <<EOF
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
plutil -lint "$staged_info" >/dev/null

validate_destination
check_output_location
if [ -d "$bundle" ]; then
  "$project_dir/scripts/provision-llama-macos.sh" "$bundle/Contents/Resources" >/dev/null
  validate_destination
  check_output_location
  mv -f "$staged_executable" "$bundle/Contents/MacOS/my-memory"
  mv -f "$staged_info" "$bundle/Contents/Info.plist"
else
  "$project_dir/scripts/provision-llama-macos.sh" "$staged_bundle/Contents/Resources" >/dev/null
  validate_destination
  check_output_location
  mv -n "$staged_bundle" .
  if [ -d "$staged_bundle" ]; then
    printf 'The bundle destination changed during packaging: %s\n' "$bundle" >&2
    exit 1
  fi
fi

printf '%s\n' "$dist/$bundle_name"
