#!/usr/bin/env bash
# Crea una biblioteca de cursos pequeña pero realista, con medios sintéticos, para probar la
# interfaz sin tocar cursos reales. La usa scripts/dev/visual-tour.sh (el recorrido de
# src/ui/tour.rs busca los cursos de fotografía, Python y guitarra, y la serie, que se generan aquí).
#
# Uso: scripts/dev/make-demo-library.sh <carpeta-destino> [archivo-de-fuente.ttf]
# Requiere: ffmpeg (con libx264, libmp3lame y drawtext) e ImageMagick.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT="${1:?Uso: make-demo-library.sh <carpeta-destino> [fuente.ttf]}"
FONT="${2:-$ROOT/assets/fonts/Inter-SemiBold.ttf}"
MAGICK="$(command -v magick || command -v convert || true)"

command -v ffmpeg >/dev/null || { echo "Falta ffmpeg." >&2; exit 1; }
[[ -n "$MAGICK" ]] || { echo "Falta ImageMagick (magick o convert)." >&2; exit 1; }
[[ -f "$FONT" ]] || { echo "No encuentro la fuente: $FONT" >&2; exit 1; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
rm -rf "$OUT"
mkdir -p "$OUT"

# video <ruta> <segundos> <color-a> <color-b> <título> <antetítulo>
video() {
  local path="$1" secs="$2" ca="$3" cb="$4" title="$5" kicker="$6"
  mkdir -p "$(dirname "$path")"
  printf '%s' "$title" > "$TMP/title.txt"
  printf '%s' "$kicker" > "$TMP/kicker.txt"
  ffmpeg -hide_banner -loglevel error -y \
    -f lavfi -i "gradients=s=1280x720:c0=${ca}:c1=${cb}:x0=0:y0=0:x1=1280:y1=720:speed=0.012:d=${secs}:r=30" \
    -f lavfi -i "sine=frequency=330:sample_rate=48000:duration=${secs}" \
    -filter_complex "[0:v]drawtext=fontfile=${FONT}:textfile=${TMP}/kicker.txt:fontsize=30:fontcolor=white@0.75:x=96:y=h/2-90,drawtext=fontfile=${FONT}:textfile=${TMP}/title.txt:fontsize=64:fontcolor=white:x=96:y=h/2-40,drawtext=fontfile=${FONT}:text='%{pts\:hms}':fontsize=26:fontcolor=white@0.6:x=96:y=h-110[v];[1:a]volume=0.05[a]" \
    -map "[v]" -map "[a]" -c:v libx264 -preset veryfast -crf 28 -pix_fmt yuv420p -c:a aac -b:a 64k -shortest "$path"
}

# audio <ruta> <segundos> <frecuencia>
audio() {
  local path="$1" secs="$2" freq="$3"
  mkdir -p "$(dirname "$path")"
  ffmpeg -hide_banner -loglevel error -y -f lavfi -i "sine=frequency=${freq}:sample_rate=44100:duration=${secs}" \
    -af "volume=0.05" -c:a libmp3lame -b:a 96k "$path"
}

# tagged <ruta> <segundos> <color-a> <color-b> <título> <antetítulo> <título-incrustado> <sinopsis>
# Como video, pero con el título y la sinopsis escritos dentro del archivo (como hacen las
# herramientas que empaquetan series: el título incrustado repite el nombre del archivo).
tagged() {
  local path="$1" secs="$2" ca="$3" cb="$4" title="$5" kicker="$6" embedded="$7" synopsis="$8"
  video "$TMP/tagged.mkv" "$secs" "$ca" "$cb" "$title" "$kicker"
  mkdir -p "$(dirname "$path")"
  ffmpeg -hide_banner -loglevel error -y -i "$TMP/tagged.mkv" -map 0 -c copy \
    -metadata "title=$embedded" -metadata "description=$synopsis" "$path"
}

# cover <ruta> <color-a> <color-b> <texto>
cover() {
  local path="$1" ca="$2" cb="$3" text="$4"
  mkdir -p "$(dirname "$path")"
  "$MAGICK" -size 1280x720 "gradient:${ca}-${cb}" \
    -font "$FONT" -fill white -pointsize 96 -gravity southwest -annotate +80+90 "$text" "$path"
}

# 1 · Fotografía: secciones, portada, materiales y numeración mixta (01, 02, 10).
P="$OUT/Fotografía Digital - De cero a profesional"
cover "$P/cover.jpg" "#0b1d2a" "#2f6f8f" "Fotografía"
video "$P/01 - Introducción/01 Bienvenida al curso.mp4" 24 "#0b1d2a" "#2f6f8f" "Bienvenida al curso" "Introducción"
video "$P/01 - Introducción/02 Cómo aprovechar este curso.mp4" 12 "#0b1d2a" "#2f6f8f" "Cómo aprovechar este curso" "Introducción"
video "$P/02 - Exposición/01 El triángulo de exposición.mp4" 12 "#1a1033" "#5b3f9e" "El triángulo de exposición" "Exposición"
video "$P/02 - Exposición/02 Apertura y profundidad de campo.mp4" 12 "#1a1033" "#5b3f9e" "Apertura y profundidad de campo" "Exposición"
video "$P/02 - Exposición/10 Práctica final de exposición.mp4" 12 "#1a1033" "#5b3f9e" "Práctica final de exposición" "Exposición"
video "$P/03 - Composición/01 Regla de los tercios.mp4" 12 "#2a1408" "#b0602a" "Regla de los tercios" "Composición"
video "$P/03 - Composición/02 Líneas guía y encuadre.mp4" 12 "#2a1408" "#b0602a" "Líneas guía y encuadre" "Composición"
mkdir -p "$P/Recursos"
"$MAGICK" -size 1240x1754 xc:white -font "$FONT" -pointsize 48 -fill black -annotate +120+200 "Guía de exposición" \
  "$P/Recursos/Guía de exposición.pdf" || echo "Aviso: ImageMagick no pudo crear el PDF de ejemplo." >&2
printf 'ISO, apertura y velocidad: notas del curso.\n' > "$P/Recursos/Notas del instructor.txt"

# 2 · Python: sin portada (se genera una), orden natural 1, 2, 3, 10 y subtítulos.
Y="$OUT/Python desde cero"
video "$Y/Clase 1 - Instalación y primeros pasos.mp4" 12 "#0d2818" "#1f7a4d" "Instalación y primeros pasos" "Clase 1"
video "$Y/Clase 2 - Variables y tipos de datos.mp4" 16 "#0d2818" "#1f7a4d" "Variables y tipos de datos" "Clase 2"
video "$Y/Clase 3 - Condicionales.mp4" 12 "#0d2818" "#1f7a4d" "Condicionales" "Clase 3"
video "$Y/Clase 10 - Funciones.mp4" 12 "#0d2818" "#1f7a4d" "Funciones" "Clase 10"
cat > "$Y/Clase 2 - Variables y tipos de datos.srt" <<'SRT'
1
00:00:00,500 --> 00:00:05,000
Una variable es un nombre que apunta a un valor.

2
00:00:05,200 --> 00:00:10,000
En Python no necesitas declarar el tipo: se infiere solo.

3
00:00:10,200 --> 00:00:15,500
Los tipos básicos son int, float, str y bool.
SRT

# 3 · Diseño UX: módulos como carpetas y portada PNG.
U="$OUT/Diseño UX Avanzado"
cover "$U/portada.png" "#2b0b1f" "#a33b6b" "Diseño UX"
video "$U/Módulo 1 - Investigación/1. Investigación de usuarios.mp4" 12 "#2b0b1f" "#a33b6b" "Investigación de usuarios" "Módulo 1"
video "$U/Módulo 1 - Investigación/2. Entrevistas que revelan.mp4" 12 "#2b0b1f" "#a33b6b" "Entrevistas que revelan" "Módulo 1"
video "$U/Módulo 2 - Prototipado/1. Del boceto al prototipo.mp4" 12 "#14213d" "#3d5a9e" "Del boceto al prototipo" "Módulo 2"

# 4 · Curso solo de audio.
G="$OUT/Guitarra acústica para principiantes"
audio "$G/01 Afinación.mp3" 10 196
audio "$G/02 Acordes básicos.mp3" 10 247
audio "$G/03 Primer ritmo.mp3" 10 294

# 5 · Una serie en una sola carpeta, con temporadas en el nombre de los archivos, títulos y
# sinopsis dentro de cada archivo y un tvshow.nfo con la sinopsis de la serie.
F="$OUT/Aventuras del Faro"
SHOW="Aventuras del Faro"
tagged "$F/$SHOW - S01E01.mkv" 14 "#101a3a" "#3a6ea5" "El faro apagado" "Temporada 1 · Episodio 1" \
  "$SHOW - S01E01 - El faro apagado.mkv" "Una tormenta apaga el faro y Lía descubre que alguien lo mantenía encendido desde hacía años."
tagged "$F/$SHOW - S01E02.mkv" 12 "#101a3a" "#3a6ea5" "La carta sin remitente" "Temporada 1 · Episodio 2" \
  "$SHOW - S01E02 - La carta sin remitente.mkv" "Entre los libros de la torre aparece una carta que nadie recuerda haber escrito."
tagged "$F/$SHOW - S01E03.mkv" 12 "#101a3a" "#3a6ea5" "Mareas" "Temporada 1 · Episodio 3" \
  "$SHOW - S01E03 - Mareas.mkv" "El mar se retira como nunca antes y deja a la vista lo que había debajo del faro."
tagged "$F/$SHOW - S02E01.mkv" 12 "#2a1408" "#c0702a" "Regreso a la isla" "Temporada 2 · Episodio 1" \
  "$SHOW - S02E01 - Regreso a la isla.mkv" "Un año después, Lía vuelve a la isla con respuestas y más preguntas."
tagged "$F/$SHOW - S02E02.mkv" 12 "#2a1408" "#c0702a" "El último guardián" "Temporada 2 · Episodio 2" \
  "$SHOW - S02E02 - El último guardián.mkv" "El antiguo guardián deja una última instrucción antes de que la luz vuelva a apagarse."
cat > "$F/tvshow.nfo" <<'NFO'
<tvshow>
  <title>Aventuras del Faro</title>
  <plot>Lía hereda un faro remoto y un secreto que lleva generaciones esperando la marea correcta.</plot>
  <genre>Aventura</genre>
  <year>2024</year>
</tvshow>
NFO

echo "Biblioteca de prueba lista en $OUT"
find "$OUT" -type f | sort
