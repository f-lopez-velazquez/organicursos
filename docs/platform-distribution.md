# Distribución multiplataforma

OrganiCursos compila desde una sola base de código Rust. Cada instalador lleva **todo lo
necesario**: el programa, FFmpeg (para reproducir cualquier formato de video o audio) y la
integración con el sistema. El usuario no instala códecs ni dependencias aparte.

## Qué se publica

| Sistema | Archivo | Para quién |
|---|---|---|
| Windows 10/11 (x64) | `OrganiCursos-<v>-Windows-x64-Setup.exe` | Instalación normal. No pide permisos de administrador. |
| Windows 10/11 (x64) | `OrganiCursos-<v>-Windows-x64-Portable.zip` | Sin instalar: la biblioteca se guarda junto al programa (ideal en una USB). |
| macOS 11+ (Apple Silicon e Intel) | `OrganiCursos-<v>-macOS.dmg` | Arrastrar `OrganiCursos.app` a Aplicaciones. Binario universal. |
| Debian, Ubuntu, Mint, Pop!_OS, Zorin… | `organicursos_<v>_amd64.deb` / `_arm64.deb` | Doble clic o `sudo apt install ./organicursos_<v>_amd64.deb`. |
| Cualquier distribución Linux | `OrganiCursos-<v>-x86_64.AppImage` / `-aarch64` | Dar permiso de ejecución y abrir. |
| Cualquier distribución Linux | `OrganiCursos-<v>-linux-x86_64.tar.xz` / `-aarch64` | Portable; `./instalar.sh` lo agrega al menú sin contraseña. |
| Arch, CachyOS, Manjaro, EndeavourOS | `organicursos-<v>-1-x86_64.pkg.tar.zst` | `sudo pacman -U …` (usa el FFmpeg de los repositorios). |

`SHA256SUMS.txt` acompaña a cada release para verificar las descargas.

### Compatibilidad en Linux

Los paquetes se compilan sobre Ubuntu 22.04 (glibc 2.35), así que funcionan en cualquier
distribución de 2022 en adelante (Ubuntu 22.04+, Debian 12+, Fedora 36+, openSUSE Leap 15.5+ /
Tumbleweed, Mint 21+, Arch y derivadas). Solo necesitan lo que trae cualquier escritorio:
ALSA (o PipeWire/PulseAudio con su capa ALSA), OpenGL/EGL y libxkbcommon. Funciona en X11 y
Wayland.

FFmpeg va dentro del paquete (`/usr/lib/organicursos` en `.deb` y AppImage, `bin/` + `lib/`
en el portable) y solo depende de glibc 2.28+.

## Discos externos y sistemas de archivos

OrganiCursos solo **lee** los videos; además intenta guardar el avance en la propia unidad
(`.organicursos/`) para que te siga a otra computadora. Si la unidad es de solo lectura, el
avance se guarda igual en la computadora.

| Formato | Windows | macOS | Linux |
|---|---|---|---|
| exFAT (memorias y discos modernos) | Lectura y escritura | Lectura y escritura | Lectura y escritura (kernel 5.7+) |
| FAT32 | Lectura y escritura | Lectura y escritura | Lectura y escritura |
| NTFS | Lectura y escritura | **Solo lectura** (el avance queda en la Mac) | Lectura y escritura (`ntfs3`, kernel 5.15+, o `ntfs-3g`) |
| APFS / HFS+ | No lo lee Windows | Lectura y escritura | HFS+ solo lectura; APFS no |
| ext4 / Btrfs / XFS | No lo lee Windows | No lo lee macOS | Lectura y escritura |

Recomendación para discos que se usan en varias computadoras: **exFAT** (funciona igual en
los tres sistemas).

En Linux, OrganiCursos abre las unidades por ti con `udisks2` (dependencia del `.deb`
recomendada y obligatoria en Arch): no hace falta montar nada a mano ni usar `sudo`. Si una
unidad NTFS quedó "sucia" por desconectarla sin expulsar, se reintenta en modo de solo lectura
para que puedas seguir viendo tus clases.

## Compilar los paquetes

Requisitos comunes: Rust estable (`rustup`). La primera vez cada script descarga FFmpeg y
verifica su SHA-256 (`scripts/fetch-ffmpeg.sh` / `fetch-ffmpeg.ps1`); se guarda en
`target/ffmpeg/<plataforma>` para las siguientes compilaciones.

### Linux

```bash
# Dependencias de compilación (Debian/Ubuntu)
sudo apt install build-essential pkg-config libasound2-dev libgl1-mesa-dev \
  libxkbcommon-dev libwayland-dev libx11-dev dpkg-dev

./scripts/build-linux-release.sh            # .tar.xz + .deb (+ AppImage si hay appimagetool)
APPIMAGETOOL=/ruta/appimagetool ./scripts/build-linux-release.sh
./scripts/build-cachyos-package.sh          # paquete Arch/CachyOS (.pkg.tar.zst)
```

Para que el binario funcione en distribuciones antiguas, compílalo en la más antigua que
quieras soportar (la CI usa un contenedor `ubuntu:22.04`).

### Windows

```powershell
winget install JRSoftware.InnoSetup        # solo para el instalador .exe
powershell -ExecutionPolicy Bypass -File .\scripts\build-windows-release.ps1
```

El runtime de C se enlaza de forma estática (`.cargo/config.toml`), así que no hace falta el
Visual C++ Redistributable. Desde Linux/macOS se puede generar el zip portable con
`./scripts/build-windows-cross.sh` (requiere `cargo-xwin`).

### macOS

```bash
./scripts/build-macos-release.sh                   # .dmg universal (arm64 + x86_64)
MACOS_ARCHS=aarch64 ./scripts/build-macos-release.sh  # solo Apple Silicon
```

Sin certificado, la app se firma *ad-hoc*: la primera vez macOS pedirá confirmar la apertura
(clic derecho → **Abrir**, o **Configuración del Sistema → Privacidad y seguridad → Abrir de
todos modos**). Con una cuenta de Apple Developer, define `MACOS_SIGN_IDENTITY` y, para
notarizar, `APPLE_ID`, `APPLE_TEAM_ID` y `APPLE_APP_PASSWORD`.

## Publicación automática

Al subir una etiqueta `v*` (o ejecutar el flujo a mano), `.github/workflows/release-bundles.yml`
genera todos los paquetes en Linux (x86_64 y ARM64), Windows y macOS, y los publica en GitHub
Releases con un único `SHA256SUMS.txt`.

## Modo portable

- Windows: el zip portable ya viene con el marcador `.organicursos-portable`.
- Linux: `ejecutar-portable.sh` dentro del `.tar.xz`.
- Cualquier sistema: `organicursos --portable`, o crear el marcador con
  `scripts/enable-portable-mode.sh <carpeta>` / `enable-portable-mode.ps1`.

En modo portable la biblioteca y el progreso viven en `portable-data/` junto al programa.
Aun sin él, cada biblioteca guarda su avance en `.organicursos/` dentro de la unidad, así que
al conectarla en otra computadora (u otro sistema operativo) todo sigue donde lo dejaste.
