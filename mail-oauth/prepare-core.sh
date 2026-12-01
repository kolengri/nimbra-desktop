#!/usr/bin/env bash
# Apply the checked OAuth access-source patch to the engine pinned by desktop and Android.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
revision=ba67f692c82c958074f6075b054f6a9e1f3e79a3
sibling="$root/../core"

check_tree() {
  local tree="$1" hash name
  test "$(git -C "$tree" rev-parse HEAD)" = "$revision" || return 1
  while read -r hash name; do
    test "$(git -C "$tree" hash-object "$name" 2>/dev/null)" = "$hash" || return 1
  done < "$here/core-files.git-hashes"
  # The changed files must be exactly the checked patch, including new files.
  local changed
  changed=$({ git -C "$tree" diff --name-only HEAD --; git -C "$tree" ls-files -o --exclude-standard; } | sort -u)
  test "$changed" = "$(cut -d' ' -f2- "$here/core-files.git-hashes" | sort)"
}

apply_tree() {
  local tree="$1"
  if check_tree "$tree"; then return; fi
  if [[ $(git -C "$tree" rev-parse HEAD) != "$revision" || -n $(git -C "$tree" status --porcelain --untracked-files=all) ]]; then
    echo 'Refusing to patch an engine checkout with a different revision or local changes.' >&2
    exit 1
  fi
  git -C "$tree" apply --check "$here/core.patch"
  git -C "$tree" apply "$here/core.patch"
  check_tree "$tree"
}

check_desktop_patch() {
  local directory="$1" expected name
  while read -r expected name; do
    if [[ $name == crates/nimbra-core/* && $(git hash-object "$directory/${name#crates/}") != "$expected" ]]; then
      echo "Patched desktop engine checksum failed for $name" >&2
      return 1
    fi
  done < "$here/core-files.git-hashes"
}

case "${1:-}" in
  apply|check)
    if [[ $# != 2 ]]; then echo 'Provide the pinned engine checkout path.' >&2; exit 2; fi
    if [[ $1 == apply ]]; then apply_tree "$2"; else check_tree "$2"; fi
    ;;
  desktop|local|release|package)
    mode=$1
    if [[ $mode == package ]]; then
      node "$root/scripts/release-engine.mjs" policy
    fi
    mkdir -p "$root/target/mail-oauth" "$root/.cargo"
    if [[ $mode == desktop ]]; then mode=$(node "$here/cargo-config.mjs" "$root" status); fi
    hash=$(git hash-object "$here/core.patch")
    relative="target/mail-oauth/vendor-$hash"
    vendor="$root/$relative"
    scratch=$(mktemp -d "$root/target/mail-oauth/prepare.XXXXXX")
    trap 'rm -rf "$scratch"' EXIT
    if [[ ! -f $vendor/nimbra-core/.cargo-checksum.json ]]; then
      git init -q "$scratch/core"
      # Both checkout and patch application must preserve the pinned release bytes.
      git -C "$scratch/core" config core.autocrlf false
      origin=https://github.com/nimbra-mail/core
      if git -C "$sibling" cat-file -e "$revision^{commit}" 2>/dev/null; then origin="$sibling"; fi
      git -C "$scratch/core" fetch -q --depth=1 "$origin" "$revision"
      git -C "$scratch/core" checkout -q --detach FETCH_HEAD
      apply_tree "$scratch/core"
      mkdir "$scratch/vendor"
      cp -R "$scratch/core/crates/nimbra-core" "$scratch/vendor/nimbra-core"
      cp "$scratch/core/LICENSE" "$scratch/vendor/nimbra-core/LICENSE"
      node "$here/vendor-checksum.mjs" "$scratch/vendor/nimbra-core"
      if [[ ! -e $vendor ]]; then mv "$scratch/vendor" "$vendor"; fi
    fi
    check_desktop_patch "$vendor"
    if [[ $mode == local ]]; then
      if [[ ! -f $sibling/crates/nimbra-core/Cargo.toml ]]; then echo "Missing developer checkout: $sibling" >&2; exit 1; fi
      hash=$(node "$here/local-snapshot.mjs" "$sibling" "$revision" "$vendor/nimbra-core" "$here/core-files.git-hashes" "$scratch/local")
      relative="target/mail-oauth/local-$hash"
      if [[ ! -d $root/$relative ]]; then mv "$scratch/local" "$root/$relative"; fi
      check_desktop_patch "$root/$relative"
    fi
    node "$here/cargo-config.mjs" "$root" "$mode" "$relative" "$revision"
    if [[ $1 == package ]]; then node "$root/scripts/release-engine.mjs" verify; fi
    ;;
  *) echo 'Usage: prepare-core.sh desktop | package | apply <engine checkout> | check <engine checkout>' >&2; exit 2 ;;
esac
