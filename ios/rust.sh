set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$SRCROOT/.."
case "$PLATFORM_NAME:$ARCHS" in
  iphoneos:arm64) target=aarch64-apple-ios ;;
  iphonesimulator:arm64) target=aarch64-apple-ios-sim ;;
  iphonesimulator:x86_64) target=x86_64-apple-ios ;;
  *) echo "error: Unsupported iOS destination $PLATFORM_NAME $ARCHS"; exit 1 ;;
esac
export CARGO_TARGET_DIR="$SRCROOT/../android/target"
export CARGO_PROFILE_DEV_DEBUG=0
# Xcode sets these for the destination. Cargo also compiles host-side build tools.
unset CC CXX LD AR SDKROOT
profile=dev
if [[ $CONFIGURATION == Release ]]; then profile=release; fi
cargo rustc --manifest-path android/Cargo.toml --locked --lib --target "$target" \
    --profile "$profile" --crate-type staticlib
if [[ $profile == dev ]]; then
    profile=debug
    if [[ $PLATFORM_NAME == iphonesimulator && -n ${SONA_TEST_AUDIO:-} ]]; then
        mkdir -p "$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH"
        cp "$SONA_TEST_AUDIO" "$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/fixture.m4a"
    fi
fi
cp "$CARGO_TARGET_DIR/$target/$profile/libsona_android.a" "$BUILT_PRODUCTS_DIR/"
