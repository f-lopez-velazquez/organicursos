#!/usr/bin/env bash
# Compila OrganiCursos para Windows x64 desde Linux o macOS (con cargo-xwin) y arma el zip
# portable con FFmpeg incluido. El instalador .exe se genera en Windows con
# scripts/build-windows-release.ps1 (o en la CI).
#
#   ENTREGA/OrganiCursos-<versión>-Windows-x64-Portable.zip
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if ! command -v cargo-xwin >/dev/null 2>&1; then
  echo "Instala cargo-xwin primero: cargo install cargo-xwin" >&2
  exit 1
fi

VERSION="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')"
TARGET="x86_64-pc-windows-msvc"
NAME="OrganiCursos-${VERSION}-Windows-x64-Portable"
WORK="$ROOT_DIR/target/windows-cross-package"
FFMPEG_DIR="${FFMPEG_DIR:-$ROOT_DIR/target/ffmpeg/windows-x86_64}"
OUT_DIR="$ROOT_DIR/ENTREGA"

echo "==> Cross-compilando OrganiCursos ${VERSION} para ${TARGET}..."
rustup target add "$TARGET" >/dev/null 2>&1 || true
cargo xwin build --release --locked --target "$TARGET" --bin organicursos

if [[ ! -f "$FFMPEG_DIR/bin/ffmpeg.exe" || ! -f "$FFMPEG_DIR/bin/ffprobe.exe" ]]; then
  bash "$ROOT_DIR/scripts/fetch-ffmpeg.sh" windows-x86_64 "$FFMPEG_DIR"
fi

rm -rf "$WORK"
P="$WORK/$NAME"
mkdir -p "$P/bin" "$OUT_DIR"
cp "target/$TARGET/release/organicursos.exe" "$P/OrganiCursos.exe"
cp "$FFMPEG_DIR"/bin/* "$P/bin/"
cp LICENSE EULA.md README.md THIRD-PARTY-NOTICES.md assets/fonts/Inter-OFL-LICENSE.txt \
  "$FFMPEG_DIR/LICENSE-ffmpeg.txt" "$P/"
printf 'portable-mode=1\r\n' > "$P/.organicursos-portable"

rm -f "$OUT_DIR/$NAME.zip"
if command -v zip >/dev/null 2>&1; then
  ( cd "$WORK" && zip -qr9 "$OUT_DIR/$NAME.zip" "$NAME" )
else
  ( cd "$WORK" && python3 -I -m zipfile -c "$OUT_DIR/$NAME.zip" "$NAME" )
fi
echo "==> Listo: $OUT_DIR/$NAME.zip"
