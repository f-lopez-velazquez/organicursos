#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')"
PKG_DIR="$ROOT_DIR/scripts/cachyos-arch"
WORK_DIR="$(mktemp -d)"
STAGE_DIR="$WORK_DIR/stage"
BUILD_PKG_DIR="$WORK_DIR/makepkg"
trap 'rm -rf "$WORK_DIR"' EXIT

echo "==> Compilando OrganiCursos ${VERSION} en modo release..."
cargo build --release -j 2 --bin organicursos

# FFmpeg llega como dependencia del sistema (el de Arch/CachyOS ya trae todos los códecs).
install -Dm755 target/release/organicursos "$STAGE_DIR/usr/bin/organicursos"
install -Dm644 packaging/linux/organicursos.desktop "$STAGE_DIR/usr/share/applications/organicursos.desktop"
for size in 16 24 32 48 64 128 256 512; do
  install -Dm644 "assets/icons/${size}x${size}.png" "$STAGE_DIR/usr/share/icons/hicolor/${size}x${size}/apps/organicursos.png"
done
install -Dm644 assets/app-icon.svg "$STAGE_DIR/usr/share/icons/hicolor/scalable/apps/organicursos.svg"
install -d "$STAGE_DIR/usr/share/metainfo" "$BUILD_PKG_DIR"
sed -e "s/@VERSION@/${VERSION}/" -e "s/@DATE@/$(date +%Y-%m-%d)/" \
  packaging/linux/mx.web.zolvek.organicursos.metainfo.xml \
  > "$STAGE_DIR/usr/share/metainfo/mx.web.zolvek.organicursos.metainfo.xml"
install -Dm644 THIRD-PARTY-NOTICES.md "$STAGE_DIR/usr/share/doc/organicursos/THIRD-PARTY-NOTICES.md"
install -Dm644 assets/fonts/Inter-OFL-LICENSE.txt "$STAGE_DIR/usr/share/licenses/organicursos/Inter-OFL-LICENSE.txt"

tar -C "$STAGE_DIR" -czf "$BUILD_PKG_DIR/payload.tar.gz" usr
cp LICENSE EULA.md "$BUILD_PKG_DIR/"
sed -E "s/^pkgver=.*/pkgver=${VERSION}/" "$PKG_DIR/PKGBUILD" > "$BUILD_PKG_DIR/PKGBUILD"

pushd "$BUILD_PKG_DIR" >/dev/null
makepkg -f --noconfirm
popd >/dev/null

mkdir -p "$ROOT_DIR/ENTREGA"
cp "$BUILD_PKG_DIR"/organicursos-*.pkg.tar.zst "$ROOT_DIR/ENTREGA/"
echo "==> Paquete Arch/CachyOS generado en $ROOT_DIR/ENTREGA/"
ls -lh "$ROOT_DIR/ENTREGA"/organicursos-${VERSION}-*.pkg.tar.zst
