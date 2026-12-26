#!/bin/sh
# Invoked by the App target before Swift compilation. Requires Rust iOS targets.
set -eu
PATH="$HOME/.cargo/bin:$PATH"
export PATH

task_root=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
task_output="$DERIVED_FILE_DIR/locall-rust/$CONFIGURATION/$PLATFORM_NAME"
task_cargo=${CARGO:-cargo}
task_target_dir=${CARGO_TARGET_DIR:-"$task_root/target"}
task_profile=debug
if [ "$CONFIGURATION" = Release ]; then
    task_profile=release
fi

build_core() {
    set -- --manifest-path "$task_root/crates/mobile/Cargo.toml" --lib --target "$task_target"
    if [ "$task_profile" = release ]; then
        set -- "$@" --release --features locall-core/restricted-adapters
    fi
    env "BINDGEN_EXTRA_CLANG_ARGS_$task_target=-isysroot \"$SDKROOT\"" "$task_cargo" build "$@"
}

mkdir -p "$task_output"
set --
for task_arch in $ARCHS; do
    case "$PLATFORM_NAME:$task_arch" in
        iphoneos:arm64) task_target=aarch64-apple-ios ;;
        iphonesimulator:arm64) task_target=aarch64-apple-ios-sim ;;
        iphonesimulator:x86_64) task_target=x86_64-apple-ios ;;
        *) echo "Unsupported Rust iOS architecture: $PLATFORM_NAME:$task_arch" >&2; exit 1 ;;
    esac
    build_core
    set -- "$@" "$task_target_dir/$task_target/$task_profile/liblocall_mobile.a"
done
if [ "$#" -eq 0 ]; then
    echo "Xcode did not supply an architecture" >&2
    exit 1
fi
xcrun lipo -create "$@" -output "$task_output/liblocall_mobile.a"
