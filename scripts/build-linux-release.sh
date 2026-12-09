#!/usr/bin/env bash
# Paquetes de Linux con todo incluido (FFmpeg va dentro: no hay que instalar códecs).
#
#   ENTREGA/OrganiCursos-<versión>-linux-<arq>.tar.xz   portable: descomprimir y abrir
#   ENTREGA/organicursos_<versión>_<arq-deb>.deb        Debian, Ubuntu, Mint, Pop!_OS, Zorin…
#   ENTREGA/OrganiCursos-<versión>-<arq>.AppImage       cualquier distribución (Fedora, openSUSE…)
#
# Variables opcionales:
#   SKIP_TESTS=1     no ejecutar `cargo test`
#   FFMPEG_DIR=...   carpeta ya preparada con scripts/fetch-ffmpeg.sh (si no, se descarga)
#   APPIMAGETOOL=... ruta a appimagetool (si no está, se omite la AppImage)
#
# Para máxima compatibilidad compila en la distribución más antigua que quieras soportar:
# el binario exige la glibc del sistema donde se compiló (la CI usa Ubuntu 22.04 → glibc 2.35).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

field() { grep -m1 "^$1" Cargo.toml | sed -E 's/^[^=]+= *"?([^"]*)"?.*/\1/'; }
VERSION="$(field version)"
HOMEPAGE="$(field homepage)"
MAINTAINER="$(grep -m1 '^authors' Cargo.toml | sed -E 's/.*\["([^"]+)".*/\1/')"

case "$(uname -m)" in
  x86_64|amd64)  ARCH=x86_64;  FF_PLATFORM=linux-x86_64;  DEB_ARCH=amd64 ;;
  aarch64|arm64) ARCH=aarch64; FF_PLATFORM=linux-aarch64; DEB_ARCH=arm64 ;;
  *) echo "Arquitectura no soportada: $(uname -m)" >&2; exit 1 ;;
esac

OUT_DIR="$ROOT_DIR/ENTREGA"
WORK="$ROOT_DIR/target/linux-package"
FFMPEG_DIR="${FFMPEG_DIR:-$ROOT_DIR/target/ffmpeg/$FF_PLATFORM}"
BIN="$ROOT_DIR/target/release/organicursos"
NAME="OrganiCursos-${VERSION}-linux-${ARCH}"

if [[ "${SKIP_TESTS:-0}" != "1" ]]; then
  echo "==> Pruebas..."
  cargo test --locked
fi
echo "==> Compilando OrganiCursos ${VERSION} (${ARCH}, release)..."
cargo build --release --locked --bin organicursos

if [[ ! -f "$FFMPEG_DIR/bin/ffmpeg" || ! -f "$FFMPEG_DIR/bin/ffprobe" ]]; then
  echo "==> Preparando FFmpeg para ${FF_PLATFORM}..."
  bash "$ROOT_DIR/scripts/fetch-ffmpeg.sh" "$FF_PLATFORM" "$FFMPEG_DIR"
fi

rm -rf "$WORK"
mkdir -p "$WORK" "$OUT_DIR"

# ── Árbol FHS común (.deb y AppImage) ───────────────────────────────────────────────────
FHS="$WORK/fhs"
install -Dm755 "$BIN" "$FHS/usr/bin/organicursos"
install -d "$FHS/usr/lib/organicursos"
cp -a "$FFMPEG_DIR/bin" "$FHS/usr/lib/organicursos/"
[[ -d "$FFMPEG_DIR/lib" ]] && cp -a "$FFMPEG_DIR/lib" "$FHS/usr/lib/organicursos/"
install -Dm644 packaging/linux/organicursos.desktop "$FHS/usr/share/applications/organicursos.desktop"
for size in 16 24 32 48 64 128 256 512; do
  install -Dm644 "assets/icons/${size}x${size}.png" "$FHS/usr/share/icons/hicolor/${size}x${size}/apps/organicursos.png"
done
install -Dm644 assets/app-icon.svg "$FHS/usr/share/icons/hicolor/scalable/apps/organicursos.svg"
install -d "$FHS/usr/share/metainfo"
sed -e "s/@VERSION@/${VERSION}/" -e "s/@DATE@/$(date +%Y-%m-%d)/" \
  packaging/linux/mx.web.zolvek.organicursos.metainfo.xml \
  > "$FHS/usr/share/metainfo/mx.web.zolvek.organicursos.metainfo.xml"
install -d "$FHS/usr/share/doc/organicursos"
cp LICENSE EULA.md THIRD-PARTY-NOTICES.md assets/fonts/Inter-OFL-LICENSE.txt \
  "$FFMPEG_DIR/LICENSE-ffmpeg.txt" "$FHS/usr/share/doc/organicursos/"

# ── Portable (.tar.xz) ──────────────────────────────────────────────────────────────────
P="$WORK/$NAME"
install -Dm755 "$BIN" "$P/organicursos"
cp -a "$FFMPEG_DIR/bin" "$P/"
[[ -d "$FFMPEG_DIR/lib" ]] && cp -a "$FFMPEG_DIR/lib" "$P/"
cp LICENSE EULA.md README.md THIRD-PARTY-NOTICES.md assets/fonts/Inter-OFL-LICENSE.txt \
  "$FFMPEG_DIR/LICENSE-ffmpeg.txt" "$P/"
cp "assets/icons/256x256.png" "$P/organicursos.png"
cp packaging/linux/instalar.sh "$P/instalar.sh"
cat > "$P/ejecutar-portable.sh" <<'EOF'
#!/usr/bin/env bash
# Guarda la biblioteca y el progreso junto a esta carpeta (ideal en una memoria USB).
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$DIR/organicursos" --portable "$@"
EOF
chmod 755 "$P/instalar.sh" "$P/ejecutar-portable.sh"
tar -C "$WORK" -cJf "$OUT_DIR/$NAME.tar.xz" "$NAME"
echo "==> Portable: $OUT_DIR/$NAME.tar.xz"

# ── Debian / Ubuntu (.deb) ──────────────────────────────────────────────────────────────
if command -v dpkg-deb >/dev/null 2>&1; then
  D="$WORK/deb"
  cp -a "$FHS" "$D"
  install -d "$D/DEBIAN"
  GLIBC_MIN="$(readelf -V "$BIN" 2>/dev/null | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sed 's/GLIBC_//' | sort -V | tail -n1)"
  INSTALLED_KB="$(du -sk "$D" | cut -f1)"
  cat > "$D/DEBIAN/control" <<EOF
Package: organicursos
Version: ${VERSION}
Section: education
Priority: optional
Architecture: ${DEB_ARCH}
Maintainer: ${MAINTAINER}
Installed-Size: ${INSTALLED_KB}
Depends: libc6 (>= ${GLIBC_MIN:-2.28}), libasound2t64 | libasound2, libegl1 | libgl1, libxkbcommon0
Recommends: udisks2
Suggests: mpv, exfatprogs, ntfs-3g
Homepage: ${HOMEPAGE}
Description: Biblioteca local y portable para tus cursos en video
 OrganiCursos ordena tus carpetas de cursos aunque cada uno nombre sus archivos
 a su manera, recuerda el segundo exacto en que te quedaste (también al cambiar
 de computadora) y sigue solo cuando reconectas un disco externo.
 .
 Incluye FFmpeg, así que reproduce cualquier formato de video sin instalar códecs.
EOF
  dpkg-deb --root-owner-group -Zxz --build "$D" "$OUT_DIR/organicursos_${VERSION}_${DEB_ARCH}.deb" >/dev/null
  echo "==> Debian/Ubuntu: $OUT_DIR/organicursos_${VERSION}_${DEB_ARCH}.deb"
else
  echo "(sin dpkg-deb: se omite el .deb)"
fi

# ── AppImage ────────────────────────────────────────────────────────────────────────────
APPIMAGETOOL="${APPIMAGETOOL:-$(command -v appimagetool || true)}"
if [[ -n "$APPIMAGETOOL" ]]; then
  A="$WORK/AppDir"
  cp -a "$FHS" "$A"
  ln -s usr/bin/organicursos "$A/AppRun"
  cp packaging/linux/organicursos.desktop "$A/organicursos.desktop"
  cp "assets/icons/256x256.png" "$A/organicursos.png"
  ln -s organicursos.png "$A/.DirIcon"
  ARCH="$ARCH" "$APPIMAGETOOL" --no-appstream "$A" "$OUT_DIR/OrganiCursos-${VERSION}-${ARCH}.AppImage"
  echo "==> AppImage: $OUT_DIR/OrganiCursos-${VERSION}-${ARCH}.AppImage"
else
  echo "(sin appimagetool: se omite la AppImage; define APPIMAGETOOL para generarla)"
fi

( cd "$OUT_DIR" && sha256sum "$NAME.tar.xz" organicursos_"${VERSION}"_*.deb OrganiCursos-"${VERSION}"-*.AppImage 2>/dev/null \
    > "SHA256SUMS-linux-${ARCH}.txt" || true )
echo "==> Listo. Sumas SHA-256 en $OUT_DIR/SHA256SUMS-linux-${ARCH}.txt"
