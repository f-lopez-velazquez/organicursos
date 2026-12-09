# Binarios opcionales de ffmpeg y ffprobe

Los instaladores ya incluyen FFmpeg (`scripts/fetch-ffmpeg.sh`). Esta carpeta sirve para
probar binarios propios durante el desarrollo.

OrganiCursos busca `ffmpeg` y `ffprobe` en el siguiente orden:
1. Variables de entorno `ORGANICURSOS_FFMPEG` / `ORGANICURSOS_FFPROBE`
2. Junto al ejecutable: `bin/`, la misma carpeta, `../lib/organicursos/bin` (paquetes Linux y
   AppImage) y `../Resources/bin` (macOS)
3. `bin/` de la carpeta de trabajo (solo en compilaciones de desarrollo)
4. `PATH` del sistema operativo (y Homebrew/MacPorts en macOS)

Si `ffmpeg` está disponible, el reproductor nativo integrado reproduce MP4, MKV, AVI, MOV, WebM, TS y prácticamente cualquier formato directamente dentro de la ventana, sin transcodificación en disco. Si no está instalado, la app sigue funcionando y puede abrir clases en `mpv` o en el reproductor del sistema.
