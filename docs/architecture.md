# Arquitectura de OrganiCursos (100% Rust)

## Decisión principal

OrganiCursos es una aplicación de escritorio **100% escrita en Rust**, sin Node.js, sin WebView (`WebKitGTK`/`WebView2`), sin extensiones C externas de `sqlite-vec` y con SQLite + FTS5 compilados estáticamente dentro del binario.

El proyecto se divide en seis módulos claros:

1. **Interfaz nativa (`src/ui/`)**: `eframe` + `egui` sobre `glow` (OpenGL), funcionando en Windows, Linux (Wayland y X11) y macOS con mínimo consumo de RAM y arranque instantáneo.
2. **Motor multimedia y reproductor nativo (`src/media/`)**:
   - Reproductor integrado que decodifica fotogramas RGBA y audio PCM sincronizado por reloj maestro de muestras (`rodio`/`cpal`), reproduciendo MP4, MKV, AVI, MOV, WebM, TS y audio directamente sin transcodificación en disco.
   - Subtítulos `.vtt` y `.srt` parseados y renderizados en Rust puro sobre el video.
   - Respaldo automático con `mpv` o reproductor del sistema si el equipo no tiene `ffmpeg`.
   - **Sincronía voz-imagen (`output.rs`)**: el reloj maestro es lo que el oyente *oye* (muestras entregadas menos la latencia de la salida). En Linux se consulta `pactl` (PipeWire/PulseAudio) para saber si la salida es Bluetooth, qué códec usa y qué latencia informa el servidor; si no informa ninguna se usa un mínimo por códec que se queda corto a propósito (adelantar la imagen molesta más que retrasarla). El ajuste manual se guarda por dispositivo (`bt:<MAC>`).
   - **Anti-suspensión (`wake.rs`)**: inhibidores de logind / ScreenSaver / GNOME (Linux), `SetThreadExecutionState` (Windows) y `caffeinate` (macOS), con una gracia de 25 s entre episodios.
   - **Fotograma decisivo (`framepick.rs`)**: lectura de fotogramas clave con `-skip_frame nokey`, recorte de barras negras y puntuación de exposición, contraste, nitidez, color y detalle, más «representatividad» frente a los demás candidatos. Versionado (`FRAMEPICK_VERSION`) para regenerar portadas cuando mejora la lógica.
3. **Almacenamiento y sincronización portable (`src/storage/` + `src/sync/`)**:
   - Base local SQLite (`rusqlite` bundled, WAL + FULL synchronous) y soporte para **Modo Portable** (`.organicursos-portable` / `portable-data/` / `--portable`).
   - **Bóveda Portable en Unidad (`.organicursos/state.json` y `.organicursos/course-state.json`)** con escritura atómica (`tmp` + `fsync` + `rename`) resistente a desconexiones y discos de solo lectura.
   - **Revinculación automática de discos externos y USB (`sysinfo::Disks`)**: si cambia la letra de unidad en Windows (`D:\` -> `E:\`) o el punto de montaje en Linux/macOS (`/run/media/...` -> `/mnt/...` / `/Volumes/...`), revincula automáticamente todas las rutas y restaura el último capítulo visto al segundo exacto.
   - **Fusión sin conflictos (LWW + unión por UUID)** para continuar el mismo disco externo en múltiples computadoras y sistemas operativos sin perder progreso, notas ni marcadores.
4. **Identidad de archivos (`src/sync/fingerprint.rs`)**:
   - Firma digital `blake3(tamaño + primeros 128 KiB + últimos 128 KiB)`, instantánea incluso en videos de varios gigabytes en memorias USB, independiente del SO o nombre de archivo.
   - Si renombras o mueves un capítulo, el indexador conserva el progreso, las notas y los marcadores.
5. **Indexador y extracción de texto (`src/indexing/`)**:
   - Ordenamiento natural de capítulos (`2` antes de `10`).
   - Extracción resiliente con timeouts de PDF, DOCX, PPTX, TXT, MD, HTML, SRT y VTT.
   - **Curso o serie (`kind.rs`)**: se decide por lo que dicen los nombres (`S02E07`, `2x07`), las carpetas de temporada, las etiquetas del archivo o un `tvshow.nfo`; «Capítulo» no cuenta porque los cursos en línea lo usan. Las series en una sola carpeta se dividen en temporadas y el nombre del episodio se extrae del título incrustado (`Serie - S01E01 - Nombre.mkv` → `Nombre`).
   - **Metadatos y descripciones (`sidecar.rs`, `media/ffprobe.rs`)**: etiquetas del contenedor y archivos acompañantes (`.nfo`, `.info.json`, `.description`, `.opf`, `README`); solo rellenan lo que el archivo no dice y nunca fallan la indexación.
   - **Reanálisis por contenido (`service::reindex_course`)**: la misma tubería acotada a una carpeta, con la poda limitada a ese contenido. Las clases conservan su identidad, así que el avance, las notas y los favoritos permanecen.
   - **Portadas (`artwork.rs`)**: prioridad usuario → `.organicursos/cover.*` → imagen de la carpeta → carátula incrustada → fotograma decisivo. Una portada elegida por la persona nunca se reemplaza sola.
6. **Búsqueda híbrida e IA local en Rust puro (`src/ai/` + `src/search/`)**:
   - FTS5 BM25 (`0.55`) + vectores semánticos locales de 384 dimensiones en Rust puro (`0.45`) almacenados como `BLOB` en SQLite.
   - Clasificación automática por categoría/dificultad, etiquetas sugeridas, resúmenes extractivos y detección de cursos similares 100% offline.
