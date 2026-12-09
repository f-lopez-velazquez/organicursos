# Contribuir a OrganiCursos

Gracias por querer mejorar OrganiCursos.

## Antes de abrir un cambio

- revisa si ya existe un issue relacionado
- describe el problema real y el comportamiento esperado
- mantén cada pull request enfocado en una sola mejora o corrección

## Flujo recomendado

1. crea una rama desde `main`
2. compila y valida con `cargo test --all-targets` y `cargo check --release --all-targets`;
   si tocas la interfaz, revisa las capturas de `./scripts/dev/visual-tour.sh`
3. explica en el pull request qué cambió, por qué cambió y cómo se validó

## Estándares del proyecto

- prioriza claridad sobre complejidad innecesaria
- evita mezclar refactors grandes con arreglos puntuales
- documenta decisiones cuando afecten empaquetado, sidecars o compatibilidad multiplataforma
- conserva consistencia con la experiencia local-first del producto

## Reportes útiles

Cuando reportes un bug, intenta incluir:

- sistema operativo y versión
- versión de OrganiCursos
- pasos para reproducir
- resultado esperado
- resultado observado
- capturas o logs, si ayudan a aislar el fallo

## Contacto del proyecto

- Sitio: https://zolvek-mx.web.app
- Issues: https://github.com/f-lopez-velazquez/organicursos/issues
- Donativos: https://paypal.me/FranciscoLopezVzqz
