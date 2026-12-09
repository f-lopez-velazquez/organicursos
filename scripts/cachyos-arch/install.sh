#!/usr/bin/env bash
set -euo pipefail

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m'
BOLD='\033[1m'

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." 2>/dev/null && pwd || true)"

find_package_file() {
  local candidate
  local version=""
  if [[ -n "$REPO_ROOT" && -f "$REPO_ROOT/Cargo.toml" ]]; then
    version="$(grep -m1 '^version' "$REPO_ROOT/Cargo.toml" | sed -E 's/.*"([^"]+)".*/\1/')"
  fi
  for candidate in \
    "$REPO_ROOT"/ENTREGA/organicursos-${version}-*.pkg.tar.zst \
    "$SCRIPT_DIR"/organicursos-${version}-*.pkg.tar.zst \
    "$REPO_ROOT"/ENTREGA/organicursos-*.pkg.tar.zst \
    "$SCRIPT_DIR"/organicursos-*.pkg.tar.zst
  do
    if [[ -f "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

echo -e "${BLUE}${BOLD}====================================================${NC}"
echo -e "${GREEN}${BOLD}   Instalador de OrganiCursos (100% Rust) CachyOS   ${NC}"
echo -e "${BLUE}${BOLD}====================================================${NC}"
echo

if [[ ! -f /etc/arch-release ]]; then
  echo -e "${RED}[ERROR] Este instalador esta pensado para CachyOS, Arch Linux y derivados.${NC}"
  exit 1
fi

command -v pacman >/dev/null 2>&1 || {
  echo -e "${RED}[ERROR] No se encontro pacman en el sistema.${NC}"
  exit 1
}

PACKAGE_FILE="$(find_package_file || true)"
if [[ -z "$PACKAGE_FILE" ]]; then
  BUILD_SCRIPT="$REPO_ROOT/scripts/build-cachyos-package.sh"
  if [[ -n "$REPO_ROOT" && -x "$BUILD_SCRIPT" ]]; then
    echo -e "${YELLOW}[1/2] Compilando paquete nativo Rust (.pkg.tar.zst)...${NC}"
    bash "$BUILD_SCRIPT"
    PACKAGE_FILE="$(find_package_file || true)"
  fi
fi

[[ -n "$PACKAGE_FILE" && -f "$PACKAGE_FILE" ]] || {
  echo -e "${RED}[ERROR] No se encontro un paquete .pkg.tar.zst para instalar.${NC}"
  echo -e "${BLUE}Genera uno con: ./scripts/build-cachyos-package.sh${NC}"
  exit 1
}

echo -e "${YELLOW}[2/2] Instalando paquete nativo...${NC}"
sudo pacman -U --needed "$PACKAGE_FILE"

echo
echo -e "${GREEN}${BOLD}OrganiCursos quedo instalado correctamente. Ejecuta: organicursos${NC}"
