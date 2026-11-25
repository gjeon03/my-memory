#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ]; then
  printf '%s\n' 'Run this script on macOS.' >&2
  exit 1
fi

architecture=$(uname -m)
case "$architecture" in
  arm64) target=aarch64-apple-darwin ;;
  x86_64) target=x86_64-apple-darwin ;;
  *)
    printf 'Unsupported macOS architecture: %s\n' "$architecture" >&2
    exit 1
    ;;
esac

cd "$(dirname "$0")/.."
project_dir=$(pwd -P)
dist="$project_dir/dist"
bundle_name='My Memory.app'
bundle="$dist/$bundle_name"
bundle_id=local.mymemory.app

for directory in "$dist" "$bundle" "$bundle/Contents" "$bundle/Contents/MacOS"; do
  if [ -L "$directory" ] || { [ -e "$directory" ] && [ ! -d "$directory" ]; }; then
    printf 'Not a regular directory: %s\n' "$directory" >&2
    exit 1
  fi
done

info="$bundle/Contents/Info.plist"
executable="$bundle/Contents/MacOS/my-memory"
if [ -d "$bundle" ]; then
  for path in "$info" "$executable"; do
    if [ -L "$path" ] || [ ! -f "$path" ]; then
      printf 'Cannot update an unrecognized bundle: %s\n' "$bundle" >&2
      exit 1
    fi
  done
  if [ "$(plutil -extract CFBundleIdentifier raw -o - "$info")" != "$bundle_id" ]; then
    printf 'Cannot replace a different application: %s\n' "$bundle" >&2
    exit 1
  fi
fi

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

mkdir -p "$dist"
staging_dir=$(mktemp -d "$dist/.my-memory.XXXXXX")
staged_bundle="$staging_dir/$bundle_name"
staged_info="$staged_bundle/Contents/Info.plist"
staged_executable="$staged_bundle/Contents/MacOS/my-memory"

cleanup() {
  rm -f "$staged_info" "$staged_executable"
  rmdir "$staged_bundle/Contents/MacOS" "$staged_bundle/Contents" "$staged_bundle" 2>/dev/null || :
  rmdir "$staging_dir"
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

if [ -d "$bundle" ]; then
  mv -f "$staged_executable" "$executable"
  mv -f "$staged_info" "$info"
else
  mv "$staged_bundle" "$bundle"
fi

printf '%s\n' "$bundle"
