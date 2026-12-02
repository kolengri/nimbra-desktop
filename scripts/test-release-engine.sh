#!/usr/bin/env bash
# Exercise release entry points without a signing identity, external writes or Git commits.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
real_git=$(command -v git)
git clone -q --no-hardlinks "$root" "$scratch/repo"
git -C "$scratch/repo" switch -q -C main HEAD
# Run the current scripts (including pre-commit edits) against a clean tracked release
# manifest, lock and changelog. Hard links let Git detect any changes to those inputs.
fixture="$scratch/repo/.release-under-test"
mkdir -p "$fixture/scripts" "$fixture/.cargo" "$scratch/tools" "$scratch/home"
echo '/.release-under-test/' >> "$scratch/repo/.git/info/exclude"
for file in Cargo.toml Cargo.lock CHANGELOG.md; do ln "$scratch/repo/$file" "$fixture/$file"; done
cp "$root/scripts/"{release,release-version.py,release-engine.mjs,bundle-macos.sh,bundle-windows.ps1} "$fixture/scripts/"
mkdir -p "$fixture/mail-oauth"
cp "$root/mail-oauth/"{prepare-core.sh,cargo-config.mjs,core.patch,vendor-checksum.mjs} "$fixture/mail-oauth/"
cd "$fixture"
rev=ba67f692c82c958074f6075b054f6a9e1f3e79a3
node mail-oauth/cargo-config.mjs "$PWD" local target/mail-oauth/local-1234 "$rev"
git show HEAD:Cargo.lock > "$scratch/committed.lock"
cmp Cargo.lock "$scratch/committed.lock"
test -z "$(git status --porcelain)"
cp .cargo/config.toml "$scratch/local-config"

cat > "$scratch/tools/refuse" <<'STUB'
#!/usr/bin/env bash
echo "$0 $*" >> "$RELEASE_TEST_CALLS"
exit 96
STUB
cat > "$scratch/tools/git" <<'STUB'
#!/usr/bin/env bash
case "$1" in
  rev-parse|status|hash-object|show) exec "$RELEASE_TEST_GIT" "$@" ;;
  *) exec "$RELEASE_TEST_TOOLS/refuse" git "$@" ;;
esac
STUB
chmod +x "$scratch/tools/"{refuse,git}
for tool in cargo rustc gh xcrun codesign spctl; do ln "$scratch/tools/refuse" "$scratch/tools/$tool"; done
cp "$scratch/tools/refuse" scripts/gpui-patch.sh
export RELEASE_TEST_GIT="$real_git" RELEASE_TEST_TOOLS="$scratch/tools" RELEASE_TEST_CALLS="$scratch/side-effects"
expect_refusal() {
  local reason=$1
  shift
  if env HOME="$scratch/home" PATH="$scratch/tools:$PATH" NIMBRA_RELEASE=1 NIMBRA_UPDATE_TEAM=FIXTURE001 "$@" >"$scratch/result" 2>&1; then
    echo "Expected release refusal from $1" >&2; exit 1
  fi
  grep -Fq "$reason" "$scratch/result" || { cat "$scratch/result" >&2; exit 1; }
  test ! -f "$RELEASE_TEST_CALLS" || { cat "$RELEASE_TEST_CALLS" >&2; exit 1; }
}
for entry in release bundle-macos.sh; do
  expect_refusal 'scripts/local-core.sh off' "scripts/$entry" 99.12.17
done
if command -v pwsh >/dev/null; then
  expect_refusal 'scripts/local-core.sh off' pwsh -NoProfile -File scripts/bundle-windows.ps1 -OutputDirectory "$fixture/package-output"
  expect_refusal 'scripts/local-core.sh off' pwsh -NoProfile -File scripts/bundle-windows.ps1 -MetadataOnly -OutputDirectory "$fixture/package-output"
fi
cmp .cargo/config.toml "$scratch/local-config"
cmp Cargo.lock "$scratch/committed.lock"
test -z "$(git status --porcelain)"
test ! -e dist && test ! -e target && test ! -e package-output

# The release path must verify unpatched files too, even if a stale vendor cache
# has a matching, locally regenerated Cargo checksum manifest.
vendor="target/mail-oauth/vendor-$(git hash-object mail-oauth/core.patch)"
node mail-oauth/cargo-config.mjs "$PWD" release "$vendor" "$rev"
mkdir -p target/mail-oauth
cp -R "$root/$vendor" "$vendor"
node scripts/release-engine.mjs verify
echo '// fixture edit' >> "$vendor/nimbra-core/src/mail.rs"
rm "$vendor/nimbra-core/.cargo-checksum.json"
node mail-oauth/vendor-checksum.mjs "$vendor/nimbra-core"
expect_refusal 'contents differ from the checked release' node scripts/release-engine.mjs metadata

# Check the version-only edit independently against the tracked bytes.
python3 scripts/release-version.py set 99.12.17
python3 scripts/release-version.py check 99.12.17
git diff --numstat -- ../Cargo.toml ../Cargo.lock | awk 'NF != 3 || $1 != 1 || $2 != 1 { exit 1 } END { if (NR != 2) exit 1 }'
echo '# unexpected dependency change' >> Cargo.lock
expect_refusal 'differs from the tracked release inputs' python3 scripts/release-version.py check 99.12.17
echo 'PASS: local mode refused before release effects, complete vendor tree verified, version edits preserve the graph.'
