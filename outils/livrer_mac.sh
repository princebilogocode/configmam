#!/usr/bin/env bash
# Compile la version macOS (Apple Silicon), crée l'application et son image disque.
# Usage : bash outils/livrer_mac.sh
set -euo pipefail
cd "$(dirname "$0")/.."

V=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
H="$HOME"
R="$PWD"
S=$'\x1f'
# Ne pas laisser de chemin personnel dans l'exécutable livré.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$H=~${S}--remap-path-prefix=$R=configmam"
cargo build --release -p configmam -p cscode -j "$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"

for f in configmam cscode; do
  if grep -aqF "$H" target/release/$f; then
    echo "$f contient encore $H" >&2
    exit 1
  fi
done

APP=dist/configmam.app
rm -rf "$APP" dist/configmam-mac.dmg dist/configmam-mac.zip
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/configmam "$APP/Contents/MacOS/configmam"
cp target/release/cscode "$APP/Contents/MacOS/cscode"
cp assets/configmam.icns "$APP/Contents/Resources/configmam.icns"
printf 'APPL????' > "$APP/Contents/PkgInfo"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>configmam</string>
  <key>CFBundleDisplayName</key><string>configmam</string>
  <key>CFBundleIdentifier</key><string>com.princebilogocode.configmam</string>
  <key>CFBundleVersion</key><string>$V</string>
  <key>CFBundleShortVersionString</key><string>$V</string>
  <key>CFBundleExecutable</key><string>configmam</string>
  <key>CFBundleIconFile</key><string>configmam.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleDevelopmentRegion</key><string>fr</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>configmam enregistre ta voix pour créer une voix personnelle ou parler à un modèle. Le son ne quitte pas ton ordinateur.</string>
  <key>NSAppleEventsUsageDescription</key><string>configmam ouvre un terminal ou une fenêtre de choix de fichier, à ta demande.</string>
  <key>NSHumanReadableCopyright</key><string>configmam, licence MIT</string>
</dict>
</plist>
PLIST

# Signature ad hoc : nécessaire sur les Mac à puce Apple après un téléchargement.
codesign --force --deep --sign - "$APP" >/dev/null
codesign --verify --deep --strict "$APP"

chmod +x "$APP/Contents/MacOS/configmam"

# Archive compressée, utile aussi sans image disque.
ditto -c -k --sequesterRsrc --keepParent "$APP" dist/configmam-mac.zip

# Image disque avec un raccourci vers le dossier Applications. Certains environnements
# (intégration continue, machines virtuelles) refusent de créer une image : le zip suffit alors.
STAGE=$(mktemp -d "${TMPDIR:-/tmp}/configmam-dmg.XXXXXX")
trap 'rm -rf "$STAGE"' EXIT
cp -R "$APP" "$STAGE/configmam.app"
ln -s /Applications "$STAGE/Applications"
if ! hdiutil create -volname "configmam $V" -srcfolder "$STAGE" -ov -format UDZO -quiet dist/configmam-mac.dmg; then
  echo "Avertissement : l'image disque n'a pas pu être créée. Le zip est prêt." >&2
  rm -f dist/configmam-mac.dmg
fi

shasum -a 256 dist/configmam-mac.zip
if [ -f dist/configmam-mac.dmg ]; then shasum -a 256 dist/configmam-mac.dmg; fi
echo "Applications prêtes :"
echo "  dist/configmam.app"
echo "  dist/configmam-mac.zip"
if [ -f dist/configmam-mac.dmg ]; then echo "  dist/configmam-mac.dmg"; fi
