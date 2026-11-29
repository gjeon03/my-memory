#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ] || [ "$(uname -m)" != arm64 ]; then
  printf '%s\n' 'The pinned llama.cpp runtime requires Apple Silicon macOS (arm64).' >&2
  exit 1
fi

project_dir=$(cd "$(dirname "$0")/.." && pwd -P)
resources=${1:-"$project_dir/target/Resources"}
runtime=llama-b12774
notice=THIRD-PARTY-NOTICES.md
asset="$runtime-bin-macos-arm64.tar.gz"
sha256=70311c4751ed3221e63f47769327dd088d7400f76dcfb81c66ec843db165814d
url="https://github.com/ggml-org/llama.cpp/releases/download/b12774/$asset"

if [ -L "$resources" ] || { [ -e "$resources" ] && [ ! -d "$resources" ]; }; then
  printf 'Not a regular resources directory: %s\n' "$resources" >&2
  exit 1
fi
mkdir -p "$resources"
cd -P "$resources"
staging=$(mktemp -d ./.my-memory-runtime.XXXXXX)
trap 'rm -rf "$staging"' EXIT
trap 'exit 1' HUP INT TERM
archive="$staging/$asset"

verify_archive() {
  printf '%s  %s\n' "$sha256" "$archive" | shasum -a 256 -c -s -
}

research="$project_dir/.research/search-evaluation/$asset"
if [ -f "$research" ] && [ ! -L "$research" ]; then
  cp "$research" "$archive"
fi
if [ ! -f "$archive" ] || ! verify_archive; then
  /usr/bin/curl -q --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --max-redirs 5 --connect-timeout 10 --max-time 120 --max-filesize 16889601 -o "$archive" "$url"
  if ! verify_archive; then
    printf '%s\n' 'The llama.cpp release SHA-256 does not match the pinned artifact.' >&2
    exit 1
  fi
fi

# Allow only a flat release directory, regular files and internal relative version links.
LC_ALL=C /usr/bin/tar -tvzf "$archive" > "$staging/listing"
if ! LC_ALL=C awk -v root="$runtime/" '
  $1 ~ /^d/ && NF == 9 && $9 == root { if (directory++) exit 1; next }
  {
    path = $9
    name = substr(path, length(root) + 1)
    if (index(path, root) != 1 || !safe(name) || name in type) exit 1
    kind = substr($1, 1, 1)
    if (kind == "l" && NF == 11 && $10 == "->" && safe($11)) {
      target[name] = $11
    } else if (kind != "-" || NF != 9) {
      exit 1
    }
    type[name] = kind
    if (needed(name)) print path
  }
  END {
    if (directory != 1 || type["llama-server"] != "-" || type["LICENSE"] != "-") exit 1
    for (name in target) {
      next_name = name
      steps = 0
      while (next_name in target) {
        next_name = target[next_name]
        if (++steps > NR || (needed(name) && !needed(next_name))) exit 1
      }
      if (type[next_name] != "-") exit 1
    }
  }
  function safe(name) { return name ~ /^[A-Za-z0-9._-]+$/ && name != "." && name != ".." }
  function needed(name) {
    return name == "llama-server" || name == "LICENSE" ||
      name ~ /^lib(ggml[.-]|llama[.]|llama-common[.]|llama-server-impl[.]|mtmd[.]).*[.]dylib$/ ||
      name ~ /^lib(ggml|llama|llama-common|llama-server-impl|mtmd)[.]dylib$/
  }
' "$staging/listing" > "$staging/members"; then
  printf '%s\n' 'The llama.cpp release contains unexpected archive entries.' >&2
  exit 1
fi

/usr/bin/tar -xzf "$archive" --no-same-owner --no-same-permissions \
  -C "$staging" -T "$staging/members"
staged="$staging/$runtime"
install -m 644 "$project_dir/docs/$notice" "$staged/$notice"
if [ "$(lipo -archs "$staged/llama-server")" != arm64 ] ||
  ! env -i "$staged/llama-server" --version >/dev/null 2>&1; then
  printf '%s\n' 'The extracted arm64 runtime or one of its libraries could not load.' >&2
  exit 1
fi

same_runtime() {
  [ ! -L "$runtime" ] && [ -d "$runtime" ] && [ -x "$runtime/llama-server" ] || return 1
  [ ! -L "$runtime/$notice" ] || return 1
  [ ! -e "$runtime/$notice" ] || [ -f "$runtime/$notice" ] || return 1
  for existing in "$runtime"/* "$runtime"/.[!.]* "$runtime"/..?*; do
    if [ -e "$existing" ] || [ -L "$existing" ]; then
      source="$staged/${existing##*/}"
      [ -f "$source" ] || return 1
    fi
  done
  for source in "$staged"/*; do
    name=${source##*/}
    [ "$name" != "$notice" ] || continue
    existing="$runtime/$name"
    if [ -L "$source" ]; then
      [ -L "$existing" ] && [ "$(readlink "$existing")" = "$(readlink "$source")" ] || return 1
    else
      [ ! -L "$existing" ] && [ -f "$existing" ] && cmp -s "$source" "$existing" || return 1
    fi
  done
}

if [ ! -e "$runtime" ] && [ ! -L "$runtime" ]; then
  mv -n "$staged" .
fi

if [ -d "$staged" ]; then
  if ! same_runtime; then
    printf 'Cannot replace an unrecognized runtime directory: %s/%s\n' "$(pwd -P)" "$runtime" >&2
    exit 1
  fi
  # Refresh only the generated file after verifying all vendor files and links.
  if ! cmp -s "$staged/$notice" "$runtime/$notice"; then
    mv -fh "$staged/$notice" "$runtime/$notice"
  fi
fi
printf '%s/%s/llama-server\n' "$(pwd -P)" "$runtime"
