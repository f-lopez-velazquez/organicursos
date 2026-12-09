#!/usr/bin/env bash
# Recorrido visual de desarrollo. Compila en modo debug (el recorrido de src/ui/tour.rs solo
# existe ahí), crea una biblioteca sintética y abre la app en modo portable —sin tocar tu
# biblioteca, tus datos ni tus unidades—. La app se maneja sola por biblioteca, curso,
# reproductor, siguiente clase, unidad desconectada y recuperación, búsqueda, ajustes,
# subtítulos, pantalla completa y audio, y guarda una captura de cada pantalla.
#
# Uso: scripts/dev/visual-tour.sh [carpeta-de-salida]      (por defecto: target/visual-tour)
#      REGENERATE=1 scripts/dev/visual-tour.sh             (vuelve a crear la biblioteca)
#
# Con gamescope instalado corre sin ventana (1600×1000). Sin él, la ventana aparece en tu
# escritorio durante el recorrido (alrededor de un minuto) y pasa un momento a pantalla completa.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="$(realpath -m "${1:-$ROOT/target/visual-tour}")"
LIBRARY="$OUT/demo-library"
APP_DIR="$OUT/app"
SHOTS="$OUT/shots"

cargo build --manifest-path "$ROOT/Cargo.toml"

if [[ ! -d "$LIBRARY" || -n "${REGENERATE:-}" ]]; then
  "$ROOT/scripts/dev/make-demo-library.sh" "$LIBRARY"
fi

# Cada recorrido empieza de cero: sin base de datos previa ni progreso guardado en la biblioteca.
rm -rf "$APP_DIR" "$SHOTS"
mkdir -p "$APP_DIR" "$SHOTS"
find "$LIBRARY" -name .organicursos -type d -prune -exec rm -rf {} +
# En modo portable los datos quedan junto al ejecutable, así que se usa una copia aparte.
cp "$ROOT/target/debug/organicursos" "$APP_DIR/"

run=(env ORGANICURSOS_TOUR="$SHOTS" RUST_LOG="${RUST_LOG:-warn}" "$APP_DIR/organicursos" --portable --open "$LIBRARY")
status=0
if command -v gamescope >/dev/null; then
  # Sin WAYLAND_DISPLAY la app usa el Xwayland de gamescope y no tu sesión gráfica.
  timeout 300 gamescope --backend headless -W 1600 -H 1000 -w 1600 -h 1000 -- \
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET "${run[@]}" >"$OUT/run.log" 2>&1 || status=$?
else
  timeout 300 "${run[@]}" >"$OUT/run.log" 2>&1 || status=$?
fi

cat "$SHOTS/tour.log" 2>/dev/null || true
if grep -q "recorrido terminado" "$SHOTS/tour.log" 2>/dev/null; then
  echo
  echo "Capturas en $SHOTS"
else
  echo "El recorrido no terminó (código $status). Revisa $OUT/run.log" >&2
  exit 1
fi
