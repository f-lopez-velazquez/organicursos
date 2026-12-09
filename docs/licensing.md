# Licensing

## Licencia del proyecto

OrganiCursos se publica bajo licencia `MIT`.

Eso significa que el código fuente puede:

- usarse en proyectos personales o profesionales
- estudiarse y modificarse
- redistribuirse
- incorporarse a otros trabajos, siempre conservando el aviso de licencia y atribución

La licencia completa está en [LICENSE](../LICENSE).

## Autoría y referencia pública

- Autor: Francisco López Velázquez
- Sitio: https://zolvek-mx.web.app
- Contacto: f.lopezvelazquez@ugto.mx

## Dependencias y binarios auxiliares

El proyecto es 100% Rust con SQLite + FTS5 embebidos estáticamente. Los instaladores incluyen
`ffmpeg` y `ffprobe` como programas independientes (OrganiCursos los ejecuta como procesos
aparte), de modo que el usuario no tiene que instalar códecs:

- Linux y Windows: compilaciones LGPL de [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds).
- macOS: compilaciones GPL v3 de [ffmpeg.martin-riedl.de](https://ffmpeg.martin-riedl.de).

Cada paquete lleva `LICENSE-ffmpeg.txt` y [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md),
que resume también las licencias de la tipografía Inter (SIL OFL 1.1, texto en
`assets/fonts/Inter-OFL-LICENSE.txt`), los íconos Phosphor (MIT) y los crates de Rust.

## Donaciones y sostenibilidad

El proyecto puede mantenerse y evolucionar de forma abierta, pero acepta apoyo voluntario:

- Donativos: https://paypal.me/FranciscoLopezVzqz
- Sitio del proyecto y autor: https://zolvek-mx.web.app

## Recomendación para releases públicas

Cuando se publiquen instaladores o bundles:

- incluir la licencia MIT
- conservar la atribución del autor
- documentar claramente la plataforma de destino
- dejar visibles los canales de soporte y donación
