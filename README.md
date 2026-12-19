# Copyza


Copiador de ficheros gratuito, multiplataforma (Windows, macOS y cualquier distro Linux) y escrito en Rust. El objetivo es que sea el mejor copiador para uso doméstico y del día a día:

- **Rápido de verdad** donde se puede ganar: ficheros pequeños, discos mecánicos, red, copias interrumpidas.
- **Fiable**: verifica cada copia con hash leyendo realmente el disco, reanuda tras cortes y nunca pierde un error en silencio.
- **Cómodo**: cola, pausa, conflictos resueltos con criterio, integración con el explorador de cada sistema.
- **Informativo a la carta**: a simple vista, solo lo esencial; quien quiera, puede ver hasta el último detalle del motor.
- **Diseño impecable** que transmita eficiencia: sobrio, rápido de abrir, sin ruido.

## Documentos

| Documento | Qué contiene |
|---|---|
| [docs/PLAN.md](docs/PLAN.md) | Plan por fases con casillas (se ve en el panel de herdr, `Ctrl+Space Alt+P`) |
| [docs/ARQUITECTURA.md](docs/ARQUITECTURA.md) | Pila técnica, módulos, estrategias por plataforma y modelo del optimizador |
| [docs/PRODUCTO.md](docs/PRODUCTO.md) | Funciones, principios de diseño y niveles de información |
| [docs/benchmarks.md](docs/benchmarks.md) | Corpus, método de medida y resultados de las comparativas |
| [docs/investigacion/01-checksums.md](docs/investigacion/01-checksums.md) | Cómo funcionan los checksums y qué garantizan |
| [docs/investigacion/02-estado-del-arte.md](docs/investigacion/02-estado-del-arte.md) | Por qué copiar no ha dado saltos y dónde están los avances (con fuentes) |
| [docs/investigacion/03-copiadores-existentes.md](docs/investigacion/03-copiadores-existentes.md) | Explorador, TeraCopy, FastCopy, Robocopy, SuperCopier… qué hace bien cada uno |
| [docs/investigacion/04-optimizador-adaptativo.md](docs/investigacion/04-optimizador-adaptativo.md) | La copia como tubería: cuándo comprimir, empaquetar, deduplicar |

## Desarrollo

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo deny check          # licencias y avisos de seguridad de las dependencias
```

Rust estable; MSRV 1.94 (comprobado en la CI). La CI compila y ejecuta los tests en Linux, macOS y Windows, en x86_64 y arm64.

Licencia: [GPL-3.0-or-later](LICENSE).

Origen: conversación del 2026-12-19 sobre checksums, estado del arte de la copia de ficheros y la idea de un copiador adaptativo.
