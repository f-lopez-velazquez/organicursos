<p align="center">
  <img src="docs/assets/repo-hero.svg" alt="OrganiCursos banner" width="100%" />
</p>

<h1 align="center">OrganiCursos (100% Rust)</h1>

<p align="center">
  Biblioteca de escritorio <strong>100% escrita en Rust</strong>, <strong>local-first</strong> y <strong>portable</strong> para organizar cursos, reproducir clases y recuperar siempre tu avance aunque tus contenidos vivan en un disco duro externo o memoria USB y cambies de computadora o sistema operativo.
</p>

## Instalar

Descarga el paquete de tu sistema desde
[Releases](https://github.com/f-lopez-velazquez/organicursos/releases). Todos incluyen FFmpeg:
reproducen cualquier formato de video o audio sin instalar nada más.

| Sistema | Descarga | Cómo |
|---|---|---|
| Windows 10/11 | `…-Windows-x64-Setup.exe` | Ejecutar. No pide permisos de administrador. |
| Windows (sin instalar) | `…-Windows-x64-Portable.zip` | Descomprimir y abrir `OrganiCursos.exe`. |
| macOS 11+ | `…-macOS.dmg` | Arrastrar a Aplicaciones. La primera vez: clic derecho → **Abrir**. |
| Ubuntu, Debian, Mint, Pop!_OS | `organicursos_…_amd64.deb` | Doble clic, o `sudo apt install ./organicursos_…_amd64.deb`. |
| Cualquier Linux | `…-x86_64.AppImage` | Dar permiso de ejecución y abrir. |
| Cualquier Linux (portable) | `…-linux-x86_64.tar.xz` | Descomprimir; `./instalar.sh` lo agrega al menú. |
| Arch / CachyOS | `organicursos-…-x86_64.pkg.tar.zst` | `sudo pacman -U organicursos-…-x86_64.pkg.tar.zst` |

Detalles por sistema, formatos de disco compatibles y cómo generar los paquetes:
[docs/platform-distribution.md](docs/platform-distribution.md).

## Por qué esta arquitectura en Rust puro

- **Un solo binario nativo multiplataforma** para **Windows, Linux (X11 y Wayland) y macOS** sin Node.js, sin React/WebView (`WebKitGTK`/`WebView2`) y sin extensiones externas de SQLite (`sqlite-vec`).
- **SQLite + FTS5 embebidos estáticamente** dentro del ejecutable (`rusqlite` bundled).
- **Recuperación automática en discos externos y memorias USB**:
  - Guarda tu avance, último capítulo visto, velocidad, volumen, notas, marcadores y favoritos tanto en SQLite local como de forma atómica en `.organicursos/state.json` (y por curso en `.organicursos/course-state.json`) dentro de la propia unidad.
  - Detecta discos externos y memorias USB conectados (`sysinfo`) y **revincula automáticamente** tus bibliotecas si cambia la letra de unidad en Windows (`D:\` -> `E:\`) o el punto de montaje en Linux/macOS (`/run/media/...` -> `/mnt/...` / `/Volumes/...`).
  - Al conectar el disco en una **máquina nueva o en otro SO**, detecta la bóveda `.organicursos` y restaura al instante todos tus avances y el **último capítulo donde te quedaste** al segundo exacto.
  - Si renombras o mueves videos, su firma digital `blake3` (cabecera + cola + tamaño) conserva el progreso, notas y marcadores.
  - Fusión bidireccional sin conflictos (LWW + UUIDs por nota/marcador) cuando alternas entre varias computadoras.
- **Reproductor nativo integrado**: reproduce MP4, MKV, AVI, MOV, WebM, TS, WMV, FLV, MPEG, VOB y clases de audio (MP3, M4A, FLAC, OGG, Opus, WAV…) directamente en la ventana nativa (`egui` + `rodio` + `ffmpeg` incluido en los instaladores), con subtítulos `.srt`/`.vtt`, marcadores, velocidad de `0.5x` a `3x`, atajos de teclado, pantalla completa real y «siguiente clase» automática. Si se desconecta el disco a media clase, continúa sola al reconectarlo.
- **Cursos, series, anime y documentales**: reconoce si una carpeta es un curso o una serie (por `S01E05`, `1x05`, carpetas «Temporada 2», un `tvshow.nfo` o las etiquetas del propio archivo), la agrupa por temporadas aunque estén todas en una sola carpeta y habla de «episodios» en vez de «clases». Toma el nombre del episodio y su sinopsis de lo que los archivos traen consigo —etiquetas del contenedor (MKV/MP4), `.nfo` de Kodi/Jellyfin, `.info.json` y `.description` de yt-dlp, `.opf` de Calibre, `README`— y los muestra bajo el título y al pasar el cursor por cada episodio.
- **Portadas con el fotograma decisivo**: si el contenido no trae portada, lee solo fotogramas clave de varios puntos de los primeros videos (rápido incluso en 4K desde un USB), recorta las barras negras y elige el más nítido, bien expuesto, colorido y representativo —sin revelar el final de una serie—. Tú puedes cambiarla por tu propia imagen, usar el fotograma que estás viendo (clic derecho sobre el video → «Usar este fotograma como portada») o volver a la automática; tu elección se guarda y viaja con la carpeta.
- **Reanalizar un contenido**: menú «⋯» de cualquier curso o serie → «Reanalizar este contenido». Vuelve a leer solo esa carpeta (orden, temporadas, títulos, descripciones y portada) sin tocar el resto de la biblioteca; tu avance, notas y favoritos se conservan.
- **Voz e imagen sincronizadas, también con Bluetooth**: detecta la salida de audio (altavoz, auriculares, barra de sonido Bluetooth y su códec) y retrasa la imagen lo necesario para que coincida con la voz; con el botón de sincronía del reproductor (o las teclas `,` y `.`) afinas a mano y OrganiCursos recuerda el ajuste para cada dispositivo.
- **El equipo no se suspende mientras reproduces**: el video mantiene la pantalla encendida y el audio evita la suspensión pero deja que la pantalla se apague (logind/GNOME en Linux, `SetThreadExecutionState` en Windows, `caffeinate` en macOS); lo libera solo al pausar.
- **Búsqueda híbrida e IA local en Rust puro**: FTS5 + embeddings semánticos de 384 dimensiones 100% offline, clasificación automática de cursos, etiquetas y detección de cursos relacionados.
- **Respaldos portables `.organi`** y **Modo Portable** (`--portable` o `.organicursos-portable`).

## Compilar y ejecutar

### Requisitos

- Rust (`cargo` + `rustc`)
- En Linux: `alsa-lib`, OpenGL/Mesa, X11/Wayland headers
- Para reproducir video al desarrollar: `ffmpeg` y `ffprobe` en el `PATH` (los instaladores ya los incluyen; ver `scripts/fetch-ffmpeg.sh`)

### Comandos principales

```bash
# Ejecutar pruebas unitarias y de integracion (incluye simulacion de discos externos y cambio de PC/SO)
cargo test --all-targets

# Ejecutar la aplicacion en modo desarrollo
cargo run --bin organicursos

# Compilar binario optimizado de produccion
cargo build --release --bin organicursos

# Ejecutar en modo portable (guarda datos junto al ejecutable)
./target/release/organicursos --portable

# Recorrido visual con capturas de cada pantalla sobre una biblioteca sintética
# (no toca tus datos; con gamescope corre sin ventana)
./scripts/dev/visual-tour.sh
```

## Scripts multiplataforma

Todos descargan FFmpeg verificado (SHA-256) la primera vez y lo incluyen en el paquete.

- Linux (`.tar.xz` portable, `.deb` y AppImage): `./scripts/build-linux-release.sh`
- Arch / CachyOS (`.pkg.tar.zst`): `./scripts/build-cachyos-package.sh`
- Windows (instalador Inno Setup + zip portable): `powershell -ExecutionPolicy Bypass -File .\scripts\build-windows-release.ps1`
- Windows desde Linux (`cargo-xwin`, zip portable): `./scripts/build-windows-cross.sh`
- macOS (`.dmg` universal, firma y notarización opcionales): `./scripts/build-macos-release.sh`
- Solo FFmpeg para una plataforma: `./scripts/fetch-ffmpeg.sh <plataforma> <carpeta>`
- Generador de licencias offline (Rust): `cargo run --bin organicursos-license-gen -- --help`

La CI (`.github/workflows/release-bundles.yml`) genera y publica todos los paquetes al subir
una etiqueta `v*`.

## Estructura del proyecto

```text
.
├── Cargo.toml
├── build.rs
├── assets/icons/              # Iconos de la aplicacion
├── assets/fonts/              # Inter (subconjunto) + licencia OFL
├── bin/                       # (gitignored) ffmpeg/ffprobe para desarrollo
├── packaging/                 # Escritorio Linux, metainfo AppStream e instalador de Windows
├── scripts/                   # Empaquetado por sistema y descarga verificada de FFmpeg
├── migrations/                # Esquema SQLite + FTS5 + sincronizacion portable
├── src/
│   ├── main.rs                # Punto de entrada CLI + ventana nativa eframe
│   ├── lib.rs
│   ├── config.rs              # Constantes y formatos soportados
│   ├── models/                # Modelos de dominio
│   ├── storage/               # Rutas multiplataforma, modo portable y deteccion de volumenes/USB
│   ├── sync/                  # Boveda portable (.organicursos), merge CRDT/LWW y firma Blake3
│   ├── db/                    # SQLite embebido + repositorios + relink transaccional
│   ├── indexing/              # Escaneo, orden natural, cursos vs series, metadatos/sinopsis, portadas, parsers PDF/DOCX/PPTX/SRT/VTT
│   ├── media/                 # Reproductor nativo Rust (video RGBA + audio rodio + subtitulos), sincronia con la salida de audio, fotograma decisivo, anti-suspension
│   ├── ai/                    # Vectores semanticos 384d y clasificacion en Rust puro
│   ├── search/                # Busqueda hibrida FTS5 + semantica
│   ├── covers/                # Importacion local y sugerencias opcionales Openverse
│   ├── export/                # Respaldos portables .organi y mantenimiento
│   ├── license/               # Verificacion offline Ed25519 (ATLAS1)
│   ├── ui/                    # Interfaz nativa completa en egui/eframe
│   └── bin/license_gen.rs     # Utilidad CLI en Rust para firmar tokens
└── tests/
    └── portable_recovery_integration.rs
```

## Autor y licencia

Creado y mantenido por **Francisco López Velázquez** (`f.lopezvelazquez@ugto.mx`).
Licencia **MIT** — [Sitio web](https://zolvek-mx.web.app) · [Donativos](https://paypal.me/FranciscoLopezVzqz).
