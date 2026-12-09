#!/usr/bin/env bash
# Descarga ffmpeg + ffprobe listos para empaquetar junto a OrganiCursos (sin depender de lo
# que tenga instalado el sistema) y verifica su SHA-256 antes de usarlos.
#
#   scripts/fetch-ffmpeg.sh <plataforma> <carpeta-destino>
#
# Plataformas: linux-x86_64, linux-aarch64, windows-x86_64, windows-aarch64,
#              macos-arm64, macos-x86_64
#
# Resultado en <carpeta-destino>:
#   bin/ffmpeg[.exe], bin/ffprobe[.exe]   (+ sus .dll en Windows)
#   lib/libav*.so.N                       (solo Linux; los binarios las buscan en ../lib)
#   LICENSE-ffmpeg.txt
#
# Fuentes:
#   Linux y Windows: compilaciones LGPL "shared" de BtbN/FFmpeg-Builds, rama estable más
#                    reciente. Solo requieren glibc 2.28+ (Linux) o Windows 10+.
#   macOS:           compilaciones estáticas firmadas de ffmpeg.martin-riedl.de (release).
# Variables opcionales:
#   FFMPEG_BRANCH  rama estable preferida de BtbN (p. ej. 9.1). Si ya no existe se usa
#                  automáticamente la más reciente publicada.
set -euo pipefail

PLATFORM="${1:-}"
DEST="${2:-}"
if [[ -z "$PLATFORM" || -z "$DEST" ]]; then
  echo "Uso: $0 <linux-x86_64|linux-aarch64|windows-x86_64|windows-aarch64|macos-arm64|macos-x86_64> <destino>" >&2
  exit 2
fi

BTBN_DL="https://github.com/BtbN/FFmpeg-Builds/releases/download/latest"
RIEDL="https://ffmpeg.martin-riedl.de/redirect/latest/macos"

need() { command -v "$1" >/dev/null 2>&1 || { echo "Falta la herramienta '$1'." >&2; exit 1; }; }
need curl

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

extract_zip() { # archivo destino
  if command -v unzip >/dev/null 2>&1; then unzip -q -o "$1" -d "$2"
  elif command -v python3 >/dev/null 2>&1; then python3 -I -m zipfile -e "$1" "$2"
  elif command -v bsdtar >/dev/null 2>&1; then bsdtar -xf "$1" -C "$2"
  else echo "No hay con qué descomprimir .zip (unzip, python3 o bsdtar)." >&2; exit 1; fi
}

fetch() { # url salida
  curl --fail --location --retry 3 --retry-delay 2 --silent --show-error -o "$2" "$1"
}

# Todo lo descargado va a una carpeta nueva y vacía; aquí no se ejecuta nada de ella.
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$DEST"
DEST="$(cd "$DEST" && pwd)"

btbn() { # sufijo-de-plataforma extensión
  local plat="$1" ext="$2" asset="" branch="${FFMPEG_BRANCH:-}"
  fetch "$BTBN_DL/checksums.sha256" "$WORK/checksums.sha256"
  if [[ -n "$branch" ]]; then
    asset="ffmpeg-n${branch}-latest-${plat}-lgpl-shared-${branch}.${ext}"
    grep -qE "[ *]${asset}\$" "$WORK/checksums.sha256" || asset=""
  fi
  if [[ -z "$asset" ]]; then
    # La rama estable más reciente (nX.Y) publicada para esta plataforma.
    asset="$(grep -oE "ffmpeg-n[0-9]+\.[0-9]+-latest-${plat}-lgpl-shared-[0-9]+\.[0-9]+\.${ext//./\\.}" \
      "$WORK/checksums.sha256" | sort -t- -k2,2V | tail -n1 || true)"
  fi
  if [[ -z "$asset" ]]; then
    echo "No se encontró una compilación estable de FFmpeg para $plat." >&2
    exit 1
  fi
  echo "==> FFmpeg: $asset"
  fetch "$BTBN_DL/$asset" "$WORK/$asset"
  local expected actual
  expected="$(grep -E "[ *]${asset}\$" "$WORK/checksums.sha256" | head -n1 | cut -d' ' -f1)"
  actual="$(sha256_of "$WORK/$asset")"
  if [[ -z "$expected" || "$expected" != "$actual" ]]; then
    echo "La suma SHA-256 de $asset no coincide; descarga descartada." >&2
    exit 1
  fi
  mkdir -p "$WORK/x"
  if [[ "$ext" == "zip" ]]; then extract_zip "$WORK/$asset" "$WORK/x"; else tar -xJf "$WORK/$asset" -C "$WORK/x"; fi
  local root
  root="$(find "$WORK/x" -mindepth 1 -maxdepth 1 -type d | head -n1)"
  rm -rf "$DEST/bin" "$DEST/lib"
  mkdir -p "$DEST/bin"
  if [[ "$ext" == "zip" ]]; then
    install -m 755 "$root/bin/ffmpeg.exe" "$root/bin/ffprobe.exe" "$DEST/bin/"
    # Las DLL de FFmpeg viven junto a los .exe (ffplay y SDL no hacen falta).
    find "$root/bin" -maxdepth 1 -iname '*.dll' ! -iname 'SDL*' -exec install -m 755 {} "$DEST/bin/" \;
  else
    install -m 755 "$root/bin/ffmpeg" "$root/bin/ffprobe" "$DEST/bin/"
    mkdir -p "$DEST/lib"
    # Solo los nombres SONAME (libavcodec.so.63...) como archivos reales: sin enlaces.
    local lib
    for lib in "$root"/lib/*.so.*; do
      [[ "$(basename "$lib")" =~ \.so\.[0-9]+$ ]] || continue
      cp -L "$lib" "$DEST/lib/"
      chmod 755 "$DEST/lib/$(basename "$lib")"
    done
  fi
  if [[ -f "$root/LICENSE.txt" ]]; then
    cp "$root/LICENSE.txt" "$DEST/LICENSE-ffmpeg.txt"
  else
    : > "$DEST/LICENSE-ffmpeg.txt"
  fi
  {
    echo
    echo "-----"
    echo "FFmpeg $asset (https://github.com/BtbN/FFmpeg-Builds), compilación LGPL."
    echo "OrganiCursos lo ejecuta como programa independiente. Código fuente de FFmpeg:"
    echo "https://ffmpeg.org/download.html"
  } >> "$DEST/LICENSE-ffmpeg.txt"
}

riedl() { # arm64|amd64
  local arch="$1" tool url resolved expected actual
  for tool in ffmpeg ffprobe; do
    url="$RIEDL/$arch/release/$tool.zip"
    # La redirección lleva a una ruta versionada; su .sha256 está justo al lado.
    resolved="$(curl --fail --location --retry 3 --retry-delay 2 --silent --show-error \
      -o "$WORK/$tool.zip" --write-out '%{url_effective}' "$url")"
    echo "==> FFmpeg: $resolved"
    fetch "$resolved.sha256" "$WORK/$tool.zip.sha256"
    expected="$(grep -oE '[0-9a-fA-F]{64}' "$WORK/$tool.zip.sha256" | head -n1 | tr 'A-F' 'a-f')"
    actual="$(sha256_of "$WORK/$tool.zip")"
    if [[ -z "$expected" || "$expected" != "$actual" ]]; then
      echo "La suma SHA-256 de $tool.zip no coincide; descarga descartada." >&2
      exit 1
    fi
    mkdir -p "$WORK/$tool" "$DEST/bin"
    extract_zip "$WORK/$tool.zip" "$WORK/$tool"
    local bin
    bin="$(find "$WORK/$tool" -type f -name "$tool" | head -n1)"
    [[ -n "$bin" ]] || { echo "El archivo $tool.zip no contiene '$tool'." >&2; exit 1; }
    install -m 755 "$bin" "$DEST/bin/$tool"
  done
  {
    echo "FFmpeg para macOS ($arch) — https://ffmpeg.martin-riedl.de"
    echo "Compilado con --enable-gpl --enable-version3: se distribuye bajo GPL v3 como"
    echo "programa independiente (OrganiCursos lo ejecuta como proceso aparte)."
    echo "Código fuente de FFmpeg: https://ffmpeg.org/download.html"
    echo "Script de compilación: https://git.martin-riedl.de/ffmpeg/build-script"
  } > "$DEST/LICENSE-ffmpeg.txt"
}

case "$PLATFORM" in
  linux-x86_64)    btbn linux64 tar.xz ;;
  linux-aarch64)   btbn linuxarm64 tar.xz ;;
  windows-x86_64)  btbn win64 zip ;;
  windows-aarch64) btbn winarm64 zip ;;
  macos-arm64)     riedl arm64 ;;
  macos-x86_64)    riedl amd64 ;;
  *) echo "Plataforma desconocida: $PLATFORM" >&2; exit 2 ;;
esac

echo "==> Listo en $DEST:"
du -sh "$DEST"/* 2>/dev/null || ls -l "$DEST"
