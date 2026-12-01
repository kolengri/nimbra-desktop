#!/usr/bin/env bash
set -euo pipefail

# Same immutable engine revision as the desktop lockfile's v0.1.21.
core_rev=ba67f692c82c958074f6075b054f6a9e1f3e79a3
ndk_version=28.2.13676358
min_sdk=26
script_dir=$(cd "$(dirname "$0")" && pwd)
sync_dir="$script_dir/../device-sync"
oauth_dir="$script_dir/../mail-oauth"
work_dir=$1
output_dir=$2
sdk_dir=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}
ndk_dir=${ANDROID_NDK_HOME:-${sdk_dir}/ndk/${ndk_version}}

case "$(uname -s)" in
    Darwin) host_tag=darwin-x86_64; host_library=libnimbra_ffi.dylib ;;
    Linux) host_tag=linux-x86_64; host_library=libnimbra_ffi.so ;;
    *) echo 'Build the Android native library on macOS or Linux.' >&2; exit 1 ;;
esac

bin="$ndk_dir/toolchains/llvm/prebuilt/$host_tag/bin"
if [[ ! -x "$bin/aarch64-linux-android${min_sdk}-clang" ]]; then
    echo "Android NDK $ndk_version is missing. Set ANDROID_NDK_HOME or install ndk;$ndk_version." >&2
    exit 1
fi
if ! awk -F ' *= *' -v version="$ndk_version" '$1 == "Pkg.Revision" && $2 == version { found=1 } END { exit !found }' \
    "$ndk_dir/source.properties"; then
    echo "Expected Android NDK $ndk_version at $ndk_dir." >&2
    exit 1
fi

mkdir -p "$work_dir" "$output_dir/jniLibs" "$output_dir/kotlin" "$output_dir/assets/licenses"
upstream_dir="$work_dir/core-$core_rev"
if [[ ! -f "$upstream_dir/Cargo.lock" ]]; then
    checkout=$(mktemp -d "$work_dir/core.XXXXXX")
    trap 'rm -rf "$checkout"' EXIT
    git -C "$checkout" init --quiet
    git -C "$checkout" fetch --quiet --depth=1 https://github.com/nimbra-mail/core "$core_rev"
    git -C "$checkout" checkout --quiet --detach FETCH_HEAD
    mv "$checkout" "$upstream_dir"
    trap - EXIT
fi
test "$(git -C "$upstream_dir" rev-parse HEAD)" = "$core_rev"
git -C "$upstream_dir" diff --quiet HEAD --
install -m 644 "$upstream_dir/LICENSE" "$output_dir/assets/licenses/Nimbra-MIT.txt"

# Keep the verified upstream checkout untouched. A separate checkout carries the
# checked shared OAuth patch and Android extension, with the original lockfile.
extension_dir="$script_dir/native"
oauth_patch=$(git hash-object "$oauth_dir/core.patch")
android_patch=$(git hash-object "$extension_dir/device-sync.patch")
core_dir="$work_dir/android-core-$core_rev-$oauth_patch-$android_patch"
extension_target="$core_dir/crates/nimbra-ffi/src/android_device_sync.rs"
if [[ ! -f "$core_dir/Cargo.lock" ]]; then
    checkout=$(mktemp -d "$work_dir/overlay.XXXXXX")
    trap 'rm -rf "$checkout"' EXIT
    git clone --quiet --shared --no-checkout "$upstream_dir" "$checkout"
    git -C "$checkout" checkout --quiet --detach "$core_rev"
    bash "$oauth_dir/prepare-core.sh" apply "$checkout"
    git -C "$checkout" apply --check "$extension_dir/device-sync.patch"
    git -C "$checkout" apply "$extension_dir/device-sync.patch"
    mv "$checkout" "$core_dir"
    trap - EXIT
fi
test "$(git -C "$core_dir" rev-parse HEAD)" = "$core_rev"
git -C "$core_dir" apply --reverse --check "$extension_dir/device-sync.patch"
if ! cmp -s "$extension_dir/android_device_sync.rs" "$extension_target"; then
    install -m 644 "$extension_dir/android_device_sync.rs" "$extension_target"
fi
cmp "$upstream_dir/Cargo.lock" "$core_dir/Cargo.lock"

export CARGO_TARGET_DIR="$work_dir/target"
bindgen="$CARGO_TARGET_DIR/debug/uniffi-bindgen"
cd "$core_dir"

# Generate Kotlin from the host library with the exact UniFFI version used by the engine.
# Linux needs its host OpenSSL headers (libssl-dev) for independently building this tool.
cargo build --locked -p nimbra-ffi --features bindgen --lib --bin uniffi-bindgen
"$bindgen" generate \
    "$CARGO_TARGET_DIR/debug/$host_library" --config "$script_dir/uniffi.toml" \
    --language kotlin --no-format --out-dir "$output_dir/kotlin"

# SQLCipher uses CommonCrypto on Apple platforms. Android needs a bundled crypto library.
# Do not link the device's private libcrypto.so, which apps cannot load.
build_for_android() {
    target_env=${rust_target//-/_}
    target_upper=$(printf '%s' "$target_env" | tr '[:lower:]' '[:upper:]')
    env "CC_$target_env=$bin/$rust_target$min_sdk-clang" \
        "AR_$target_env=$bin/llvm-ar" \
        "RANLIB_$target_env=$bin/llvm-ranlib" \
        "CARGO_TARGET_${target_upper}_LINKER=$bin/$rust_target$min_sdk-clang" \
        cargo build --locked --release --target "$rust_target" "$@"
}

for abi in arm64-v8a x86_64; do
    case "$abi" in
        arm64-v8a) rust_target=aarch64-linux-android ;;
        x86_64) rust_target=x86_64-linux-android ;;
    esac
    build_for_android \
        -p nimbra-ffi -p nimbra-core --features rusqlite/bundled-sqlcipher-vendored-openssl --lib
    build_for_android --manifest-path "$sync_dir/Cargo.toml" --features uniffi --lib
    mkdir -p "$output_dir/jniLibs/$abi"
    for lib in nimbra_ffi device_sync; do
        "$bin/llvm-strip" --strip-debug \
            -o "$output_dir/jniLibs/$abi/lib$lib.so" \
            "$CARGO_TARGET_DIR/$rust_target/release/lib$lib.so"
    done
done

# Both libraries use UniFFI 0.33. Generate the sync bindings directly from the ELF exports.
cd "$sync_dir"
"$bindgen" generate "$CARGO_TARGET_DIR/aarch64-linux-android/release/libdevice_sync.so" \
    --config "$script_dir/uniffi.toml" --language kotlin --no-format --out-dir "$output_dir/kotlin"
