# Release Checklist (100% Rust)

## Pre-release

- Confirmar `cargo test --all-targets` sin errores ni advertencias.
- Confirmar `cargo build --release --bin organicursos` en Linux, Windows y macOS.
- Confirmar pruebas de recuperacion portable (revinculacion de discos externos, restauracion de ultimo capitulo en maquina nueva, fusion bidireccional y relink por firma Blake3).
- Verificar que cada paquete incluye FFmpeg (`bin/ffmpeg`, `bin/ffprobe` y, en Linux, `lib/`) y que la app reproduce un MKV/H.265 y un MP3 sin FFmpeg instalado en el sistema.
- Instalar cada paquete en una máquina limpia: Windows 10/11 sin Visual C++ Redistributable, macOS (Apple Silicon e Intel) y una distribución Linux antigua soportada (Ubuntu 22.04).
- Si se emitiran licencias offline firmadas, compilar con `ATLAS_LICENSE_PUBLIC_KEY_PEM` configurada y generar tokens con `cargo run --bin organicursos-license-gen`.
- Si se distribuira como paquete portable, incluir `.organicursos-portable` o `ejecutar-portable.sh` (los scripts de empaquetado ya lo hacen).
- Confirmar que `Cargo.lock` está versionado: la CI compila con `--locked`.
- Confirmar que `cargo audit` no reporta vulnerabilidades (el flujo Security Hygiene lo corre en cada push y cada lunes). Las únicas excepciones están en `.cargo/audit.toml`, cada una con su motivo; revísalas al subir dependencias grandes (por ejemplo egui).

## Product QA

- Flujo de primera biblioteca y deteccion automatica de discos externos / memorias USB.
- Indexacion de videos, audios, PDFs, DOCX, PPTX y subtitulos con ordenamiento natural.
- Reanudacion exacta al ultimo capitulo y segundo donde se quedo.
- Desconectar y reconectar disco externo en otra letra/punto de montaje -> revinculacion automatica.
- Conectar el mismo disco en otra PC o SO -> restauracion completa desde `.organicursos/state.json`.
- Busqueda hibrida FTS5 + semantica local en Rust.
- Seleccion de portada local y remota (opt-in Openverse).
- Exportacion e importacion de respaldo `.organi`.
- Comportamiento en modo offline y modo de bajo consumo.
