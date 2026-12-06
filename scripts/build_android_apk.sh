#!/bin/zsh
set -eu

REPO_ROOT="${0:A:h:h}"
SDK_ROOT="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
NDK_DIR=$(ls -d "$SDK_ROOT"/ndk/* 2>/dev/null | sort -V | tail -n 1)
if [[ -z "$NDK_DIR" ]]; then
  print -u2 "Android NDK not found under $SDK_ROOT/ndk"
  exit 1
fi
NDK_BIN="$NDK_DIR/toolchains/llvm/prebuilt/darwin-x86_64/bin"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/aarch64-linux-android24-clang"
export CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang"
export CXX_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang++"
export AR_aarch64_linux_android="$NDK_BIN/llvm-ar"

print "==> 1. Cross-compiling Rust Iroh JNI bridge (arm64-v8a)..."
(
  cd "$REPO_ROOT/android/rust-bridge"
  cargo build --release --target aarch64-linux-android
)
mkdir -p "$REPO_ROOT/android/app/src/main/jniLibs/arm64-v8a"
cp "$REPO_ROOT/android/rust-bridge/target/aarch64-linux-android/release/libanimus_iroh.so" \
   "$REPO_ROOT/android/app/src/main/jniLibs/arm64-v8a/"

print "==> 2. Building Android APK..."
export JAVA_HOME="${JAVA_HOME:-$HOME/.local/jdk-21/Contents/Home}"
export ANDROID_HOME="$SDK_ROOT"
export ANDROID_SDK_ROOT="$SDK_ROOT"
GRADLE_BIN="${GRADLE_BIN:-$HOME/.local/gradle-8.10.2/bin/gradle}"
(
  cd "$REPO_ROOT/android"
  "$GRADLE_BIN" --no-daemon assembleDebug
)

OUT_APK="$REPO_ROOT/android/app/build/outputs/apk/debug/app-debug.apk"
print "Built APK: $OUT_APK"
