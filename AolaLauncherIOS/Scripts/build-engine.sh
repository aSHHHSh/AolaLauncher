#!/bin/bash
# Called by Xcode before Swift compilation. Cargo tracks the shared engine sources.
set -euo pipefail
source "$(dirname "$0")/environment.sh"
case "$PLATFORM_NAME" in
    iphoneos) target=aarch64-apple-ios ;;
    iphonesimulator) target=aarch64-apple-ios-sim ;;
    *) echo "error: Unsupported platform: $PLATFORM_NAME" >&2; exit 1 ;;
esac

args=(build --locked --manifest-path Engine/Cargo.toml --lib --target "$target")
case "$CONFIGURATION" in
    Debug) profile=debug ;;
    Release) profile=release; args+=(--release) ;;
    *) echo "error: Unsupported configuration: $CONFIGURATION" >&2; exit 1 ;;
esac
case "$XINGQI_ONLINE" in
    NO) ;;
    YES) args+=(--features online) ;;
    *) echo "error: XINGQI_ONLINE must be YES or NO." >&2; exit 1 ;;
esac

# Let rustc select macOS for host build scripts and the target SDK for the library.
unset SDKROOT CC CXX CFLAGS CXXFLAGS CPPFLAGS LD AR
export CARGO_TARGET_DIR="$PROJECT_TEMP_DIR/Cargo"
cargo "${args[@]}"
library="$CARGO_TARGET_DIR/$target/$profile/libxingqi_ios.a"
mkdir -p "$DERIVED_FILE_DIR"
if ! cmp -s "$library" "$SCRIPT_OUTPUT_FILE_0"; then
    cp "$library" "$SCRIPT_OUTPUT_FILE_0"
fi
