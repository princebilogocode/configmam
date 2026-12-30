#!/usr/bin/env bash
# Compile la version publiée et son installateur, sans chemin personnel dans l'exécutable.
set -e
cd "$(dirname "$0")/.."
H="$(cygpath -w "$HOME")"; R="$(cygpath -w "$PWD")"
S=$'\x1f'
# remplace les rustflags de .cargo/config.toml : crt-static doit être répété ici
export CARGO_ENCODED_RUSTFLAGS="-C${S}target-feature=+crt-static${S}--remap-path-prefix=$H=~${S}--remap-path-prefix=$R=configmam"
cargo build --release -j 6 -p configmam -p cscode
for f in configmam cscode; do
  if grep -aqiF "$H" target/release/$f.exe; then echo "$f.exe contient encore $H" >&2; exit 1; fi
done
"$LOCALAPPDATA/Programs/Inno Setup 6/ISCC.exe" //Q installer/configmam.iss
V=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cp "dist/configmam-$V-setup.exe" dist/configmam-setup.exe
cp target/release/configmam.exe dist/configmam-portable.exe
cp target/release/cscode.exe dist/cscode.exe
sha256sum dist/configmam-setup.exe dist/configmam-portable.exe dist/cscode.exe
