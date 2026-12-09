#!/usr/bin/env bash
# macOS: OrganiCursos.app universal (Apple Silicon + Intel) con FFmpeg incluido, en un .dmg.
#
#   ENTREGA/OrganiCursos-<versión>-macOS.dmg
#
# Variables opcionales:
#   SKIP_TESTS=1
#   MACOS_ARCHS="aarch64 x86_64"   arquitecturas a incluir (por defecto ambas: binario universal)
#   MACOS_SIGN_IDENTITY="Developer ID Application: …"
#                                  firma con tu certificado; sin ella se firma ad-hoc
#   APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD
#                                  si están las tres (y hay identidad), se notariza el .dmg
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')"
ARCHS="${MACOS_ARCHS:-aarch64 x86_64}"
WORK="$ROOT_DIR/target/macos-package"
APP="$WORK/OrganiCursos.app"
OUT_DIR="$ROOT_DIR/ENTREGA"
DMG="$OUT_DIR/OrganiCursos-${VERSION}-macOS.dmg"

if [[ "${SKIP_TESTS:-0}" != "1" ]]; then
  echo "==> Pruebas..."
  cargo test --locked
fi

bins=()
ffmpegs=()
ffprobes=()
FF_LICENSE=""
for arch in $ARCHS; do
  target="${arch}-apple-darwin"
  case "$arch" in
    aarch64) ff_platform=macos-arm64 ;;
    x86_64)  ff_platform=macos-x86_64 ;;
    *) echo "Arquitectura no soportada: $arch" >&2; exit 1 ;;
  esac
  echo "==> Compilando OrganiCursos ${VERSION} para ${target}..."
  rustup target add "$target" >/dev/null 2>&1 || true
  cargo build --release --locked --bin organicursos --target "$target"
  bins+=("target/$target/release/organicursos")

  ff_dir="$ROOT_DIR/target/ffmpeg/$ff_platform"
  if [[ ! -f "$ff_dir/bin/ffmpeg" || ! -f "$ff_dir/bin/ffprobe" ]]; then
    bash "$ROOT_DIR/scripts/fetch-ffmpeg.sh" "$ff_platform" "$ff_dir"
  fi
  ffmpegs+=("$ff_dir/bin/ffmpeg")
  ffprobes+=("$ff_dir/bin/ffprobe")
  FF_LICENSE="$ff_dir/LICENSE-ffmpeg.txt"
done

echo "==> Armando OrganiCursos.app..."
rm -rf "$WORK"
mkdir -p "$APP/Contents/MacOS/bin" "$APP/Contents/Resources" "$OUT_DIR"
lipo -create "${bins[@]}" -output "$APP/Contents/MacOS/organicursos"
lipo -create "${ffmpegs[@]}" -output "$APP/Contents/MacOS/bin/ffmpeg"
lipo -create "${ffprobes[@]}" -output "$APP/Contents/MacOS/bin/ffprobe"
chmod 755 "$APP/Contents/MacOS/organicursos" "$APP/Contents/MacOS/bin/ffmpeg" "$APP/Contents/MacOS/bin/ffprobe"
cp assets/icons/icon.icns "$APP/Contents/Resources/icon.icns"
cp LICENSE EULA.md THIRD-PARTY-NOTICES.md assets/fonts/Inter-OFL-LICENSE.txt "$FF_LICENSE" \
  "$APP/Contents/Resources/"

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>es</string>
  <key>CFBundleName</key><string>OrganiCursos</string>
  <key>CFBundleDisplayName</key><string>OrganiCursos</string>
  <key>CFBundleIdentifier</key><string>mx.web.zolvek.organicursos</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleExecutable</key><string>organicursos</string>
  <key>CFBundleIconFile</key><string>icon.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.education</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSRemovableVolumesUsageDescription</key>
  <string>OrganiCursos abre tus cursos desde discos externos y memorias USB, y guarda ahí tu avance para que te siga a otra computadora.</string>
  <key>NSNetworkVolumesUsageDescription</key>
  <string>OrganiCursos abre tus cursos guardados en unidades de red.</string>
  <key>NSDocumentsFolderUsageDescription</key>
  <string>OrganiCursos abre los cursos que guardas en Documentos.</string>
  <key>NSDownloadsFolderUsageDescription</key>
  <string>OrganiCursos abre los cursos que guardas en Descargas.</string>
  <key>NSDesktopFolderUsageDescription</key>
  <string>OrganiCursos abre los cursos que guardas en el Escritorio.</string>
</dict>
</plist>
EOF
printf 'APPL????' > "$APP/Contents/PkgInfo"

echo "==> Firmando..."
IDENTITY="${MACOS_SIGN_IDENTITY:--}"
sign_flags=(--force --sign "$IDENTITY")
if [[ "$IDENTITY" != "-" ]]; then
  sign_flags+=(--options runtime --timestamp)
fi
# Primero lo de adentro, al final el paquete completo.
codesign "${sign_flags[@]}" "$APP/Contents/MacOS/bin/ffmpeg"
codesign "${sign_flags[@]}" "$APP/Contents/MacOS/bin/ffprobe"
codesign "${sign_flags[@]}" "$APP"
codesign --verify --deep --strict "$APP"

echo "==> Creando el .dmg..."
DMG_SRC="$WORK/dmg"
mkdir -p "$DMG_SRC"
cp -R "$APP" "$DMG_SRC/"
ln -s /Applications "$DMG_SRC/Aplicaciones"
rm -f "$DMG"
hdiutil create -volname "OrganiCursos" -srcfolder "$DMG_SRC" -ov -format UDZO "$DMG" >/dev/null

if [[ "$IDENTITY" != "-" ]]; then
  codesign --force --sign "$IDENTITY" --timestamp "$DMG"
  if [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
    echo "==> Notarizando (puede tardar unos minutos)..."
    xcrun notarytool submit "$DMG" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
      --password "$APPLE_APP_PASSWORD" --wait
    xcrun stapler staple "$DMG"
  fi
fi

( cd "$OUT_DIR" && shasum -a 256 "$(basename "$DMG")" > SHA256SUMS-macos.txt )
echo "==> Listo: $DMG"
