#!/usr/bin/env bash
# Compile l'application Android : le cœur en Rust, puis l'APK. « --coeur » s'arrête au cœur.
# Demande : le SDK Android, son NDK 28, cargo-ndk et Java 17 ou plus récent.
set -e
cd "$(dirname "$0")/.."
export ANDROID_HOME="${ANDROID_HOME:-C:/Android}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/28.2.13676358}"
abs() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
H="$(abs "$HOME")"; R="$(abs "$PWD")"
S=$'\x1f'
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$H=~${S}--remap-path-prefix=$R=configmam"
SO=android/app/src/main/jniLibs
cargo ndk -t arm64-v8a -P 28 -o "$SO" build --profile mobile -p configmam-mobile --lib
if grep -aqiF "$H" "$SO/arm64-v8a/libcoeur.so"; then echo "Le cœur contient encore $H" >&2; exit 1; fi
[ "$1" = "--coeur" ] && exit
cd android
sh ./gradlew --console=plain assembleRelease
