# Componentes de terceros

OrganiCursos se distribuye con los siguientes componentes. Cada uno conserva su propia
licencia.

## FFmpeg (incluido en los instaladores)

OrganiCursos usa `ffmpeg` y `ffprobe` como **programas independientes**: los ejecuta como
procesos aparte para leer y decodificar los videos. No están enlazados al ejecutable de
OrganiCursos.

| Sistema | Origen de la compilación | Licencia |
|---|---|---|
| Linux y Windows | [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds), variante LGPL | LGPL |
| macOS | [ffmpeg.martin-riedl.de](https://ffmpeg.martin-riedl.de), versión estable | GPL v3 |

- El texto completo de la licencia va junto a los binarios, en `LICENSE-ffmpeg.txt`.
- Código fuente de FFmpeg: <https://ffmpeg.org/download.html>
- Scripts con los que se compilaron:
  <https://github.com/BtbN/FFmpeg-Builds> y <https://git.martin-riedl.de/ffmpeg/build-script>
- Puedes reemplazar esos binarios por otros: basta con poner tus `ffmpeg` y `ffprobe` en la
  carpeta `bin/` del programa, o indicar su ruta con las variables `ORGANICURSOS_FFMPEG` y
  `ORGANICURSOS_FFPROBE`.

## Tipografía Inter

Copyright (c) 2016 The Inter Project Authors (<https://github.com/rsms/inter>).
Licencia SIL Open Font License 1.1. OrganiCursos incluye un subconjunto de la fuente.

## Phosphor Icons

Copyright (c) 2020 Phosphor Icons (<https://phosphoricons.com>). Licencia MIT.

## Bibliotecas de Rust

OrganiCursos está escrito en Rust y usa bibliotecas de código abierto (egui/eframe, rusqlite
con SQLite incluido, rodio, image, sysinfo y otras) publicadas bajo licencias MIT, Apache 2.0,
BSD, Zlib o de dominio público. El listado completo, con sus versiones, está en `Cargo.lock`;
para generar los textos de licencia puedes usar `cargo about generate` o `cargo license`.
