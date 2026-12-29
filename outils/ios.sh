#!/usr/bin/env bash
# Sur un Mac avec Xcode 16 ou plus récent : compile le cœur en Rust pour l'iPhone et le simulateur, puis l'application.
#   bash outils/ios.sh            compile pour le simulateur, sans compte Apple
#   bash outils/ios.sh --ipa      compile aussi pour un vrai iPhone, sans signature : dist/configmam-iphone.ipa
#   bash outils/ios.sh --coeur    seulement le cœur ; ouvrir ensuite ios/configmam.xcodeproj pour l'installer sur un iPhone
set -e
cd "$(dirname "$0")/.."
export IPHONEOS_DEPLOYMENT_TARGET=17.0
S=$'\x1f'
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~${S}--remap-path-prefix=$PWD=configmam"
for paire in aarch64-apple-ios:iphoneos aarch64-apple-ios-sim:iphonesimulator; do
  cible=${paire%%:*}
  rustup target add "$cible"
  cargo rustc --profile mobile -p configmam-mobile --lib --target "$cible" --crate-type staticlib
  mkdir -p "ios/coeur/${paire##*:}"
  cp "${CARGO_TARGET_DIR:-target}/$cible/mobile/libcoeur.a" "ios/coeur/${paire##*:}/"
done
[ "$1" = "--coeur" ] && exit
xcodebuild -project ios/configmam.xcodeproj -scheme configmam -configuration Release -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' -derivedDataPath ios/build CODE_SIGNING_ALLOWED=NO build
[ "$1" = "--ipa" ] || exit 0
xcodebuild -project ios/configmam.xcodeproj -scheme configmam -configuration Release -sdk iphoneos \
  -destination 'generic/platform=iOS' -derivedDataPath ios/build CODE_SIGNING_ALLOWED=NO build
rm -rf ios/build/ipa && mkdir -p ios/build/ipa/Payload dist
cp -R ios/build/Build/Products/Release-iphoneos/configmam.app ios/build/ipa/Payload/
(cd ios/build/ipa && zip -qry ../../../dist/configmam-iphone.ipa Payload)
