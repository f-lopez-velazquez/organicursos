#!/usr/bin/env bash
# Agrega OrganiCursos al menú de aplicaciones de tu usuario (sin contraseña de administrador)
# usando esta misma carpeta. Si después la mueves, vuelve a ejecutar este script.
#
#   ./instalar.sh          crea el acceso en el menú
#   ./instalar.sh --quitar lo quita (no borra tus cursos ni tu progreso)
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
DESKTOP_FILE="$DATA_HOME/applications/organicursos.desktop"
ICON_FILE="$DATA_HOME/icons/hicolor/256x256/apps/organicursos.png"

refresh() {
  command -v update-desktop-database >/dev/null 2>&1 \
    && update-desktop-database "$DATA_HOME/applications" >/dev/null 2>&1 || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 \
    && gtk-update-icon-cache -q -t "$DATA_HOME/icons/hicolor" >/dev/null 2>&1 || true
}

if [[ "${1:-}" == "--quitar" ]]; then
  rm -f "$DESKTOP_FILE" "$ICON_FILE"
  refresh
  echo "Listo: OrganiCursos ya no aparece en el menú. Tus cursos y tu progreso siguen intactos."
  exit 0
fi

install -Dm644 "$DIR/organicursos.png" "$ICON_FILE"
mkdir -p "$(dirname "$DESKTOP_FILE")"
cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=OrganiCursos
GenericName=Biblioteca de cursos
Comment=Tus cursos en video, ordenados y listos para seguir donde lo dejaste
Exec="$DIR/organicursos" %F
Icon=organicursos
Terminal=false
StartupNotify=true
StartupWMClass=organicursos
Categories=Education;
EOF
chmod 644 "$DESKTOP_FILE"
refresh

echo "Listo: busca «OrganiCursos» en tu menú de aplicaciones."
if ! command -v udisksctl >/dev/null 2>&1; then
  echo
  echo "Sugerencia: instala «udisks2» para que OrganiCursos abra solo tus discos y memorias USB."
fi
