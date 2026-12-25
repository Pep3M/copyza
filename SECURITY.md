# Seguridad

## Versiones con soporte

Copyza está en beta pública (0.9). Solo se corrigen fallos en la última versión publicada; la 1.0 y siguientes tendrán soporte al menos hasta la versión menor siguiente.

| Versión | Soporte |
|---|---|
| 0.9.x (beta) | Sí, la última |
| Anteriores | No |

## Cómo informar de una vulnerabilidad

**No abras una incidencia pública.** Usa el aviso privado de GitHub: [Report a vulnerability](https://github.com/Pep3M/copyza/security/advisories/new).

Cuenta qué versión, en qué sistema, cómo se reproduce y qué impacto tiene. Respuesta en 7 días como mucho; si se confirma, se publica la corrección y un aviso, con tu nombre si quieres.

## Qué nos interesa especialmente

- Cualquier forma de que Copyza escriba, borre o sustituya ficheros fuera del destino pedido (enlaces simbólicos, rutas con `..`, nombres raros).
- Las actualizaciones automáticas: aceptar un JSON o un artefacto que no esté firmado con la clave de Copyza, o un salto a una versión anterior.
- El agente de copias entre equipos (`copyza agent`) y su protocolo.
- La integración con los exploradores (Fase 4): que una ruta pueda inyectar órdenes en un menú.

## Cómo verificar lo que descargas

Cada release trae `SHA256SUMS` y, desde que se active la clave, `copyza-actualizacion.json` firmado con minisign. La clave pública está en [`crates/copyza-version/clave-publica.txt`](crates/copyza-version/clave-publica.txt):

```sh
sha256sum -c SHA256SUMS --ignore-missing
minisign -Vm copyza-actualizacion.json -P "$(grep -m1 "^RW" clave-publica.txt)"
```
