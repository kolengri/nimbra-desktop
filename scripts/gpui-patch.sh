#!/usr/bin/env bash
# Builds third_party/gpui (gitignored) from gpui 0.2.2 on crates.io plus patches/gpui.patch.
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: scripts/gpui-patch.sh <command>

Cargo builds gpui from third_party/gpui ([patch.crates-io] in Cargo.toml). That folder is not
in the repo: it is the published crate (version and checksum below) with patches/gpui.patch
applied, made by this script.

  sync    make third_party/gpui from the crate and the patch; does nothing when it is current
  write   regenerate patches/gpui.patch from an edited third_party/gpui, keeping its header
  check   require third_party/gpui to equal the crate plus the patch exactly
EOF
}

root=$(git rev-parse --show-toplevel)
version=0.2.2
# The checksum crates.io (and Cargo.lock, before the patch) gives for gpui 0.2.2.
sha256=979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707
patch="$root/patches/gpui.patch"
tree="$root/third_party/gpui"
# Records which patch the tree was made from, so sync knows when to remake it.
stamp=.gpui-patch
excludes=(--exclude .DS_Store --exclude target --exclude "$stamp")
scratch=""
trap '[[ -z "$scratch" ]] || rm -rf "$scratch"' EXIT

hash_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$@"
  else
    shasum -a 256 "$@"
  fi
}

patch_sum() {
  { echo "$version $sha256"; cat "$patch"; } | hash_sha256 | cut -d' ' -f1
}

# Unpacks the pristine crate into $1/third_party/gpui, verifying its checksum.
pristine_into() {
  local dir=$1 crate="$1/gpui-$version.crate"
  mkdir -p "$dir/third_party"
  curl -fsSL --proto '=https' --retry 3 -o "$crate" \
    "https://static.crates.io/crates/gpui/gpui-$version.crate"
  if [[ $(hash_sha256 "$crate" | cut -d' ' -f1) != "$sha256" ]]; then
    echo "gpui-patch: checksum mismatch for gpui-$version.crate" >&2
    exit 1
  fi
  tar -xzf "$crate" -C "$dir/third_party"
  rm -f "$crate"
  mv "$dir/third_party/gpui-$version" "$dir/third_party/gpui"
  # The registry adds this; it is not part of the source.
  rm -f "$dir/third_party/gpui/.cargo_vcs_info.json"
}

# The crate plus the patch, in $1/third_party/gpui ($1 is a fresh scratch folder).
patched_into() {
  pristine_into "$1"
  git init -q "$1"
  git -C "$1" apply --whitespace=nowarn "$patch"
}

sync_tree() {
  local sum
  sum=$(patch_sum)
  if [[ -f "$tree/$stamp" && $(cat "$tree/$stamp") == "$sum" ]]; then
    return
  fi
  scratch=$(mktemp -d)
  patched_into "$scratch"
  echo "$sum" >"$scratch/third_party/gpui/$stamp"
  rm -rf "$tree"
  mkdir -p "$root/third_party"
  mv "$scratch/third_party/gpui" "$tree"
  echo "gpui-patch: made third_party/gpui (gpui $version + patches/gpui.patch)"
}

write_patch() {
  scratch=$(mktemp -d)
  pristine_into "$scratch"
  git init -q "$scratch"
  git -C "$scratch" add -A
  git -C "$scratch" -c user.name=gpui-patch -c user.email=gpui-patch@localhost commit -q -m base
  rsync -a --delete "${excludes[@]}" "$tree/" "$scratch/third_party/gpui/"
  git -C "$scratch" add -A
  {
    sed '/^diff --git /,$d' "$patch"
    git -C "$scratch" diff --cached --binary --full-index
  } >"$patch.new"
  mv "$patch.new" "$patch"
  patch_sum >"$tree/$stamp"
  echo "gpui-patch: wrote $patch"
}

check_tree() {
  scratch=$(mktemp -d)
  patched_into "$scratch"
  diff -r "${excludes[@]}" "$scratch/third_party/gpui" "$tree"
  echo "gpui-patch: third_party/gpui is gpui $version + patches/gpui.patch"
}

case "${1:-}" in
  sync) sync_tree ;;
  write) write_patch ;;
  check) check_tree ;;
  -h | --help) usage ;;
  *) usage >&2; exit 2 ;;
esac
