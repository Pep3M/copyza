# Checksums: cómo verifican una copia

## Qué es

Una función hash (SHA-256, BLAKE3, MD5, CRC32…) **lee todos los bytes** del fichero y los mezcla en un estado interno de tamaño fijo. El resultado es una huella corta: 256 bits para SHA-256 y BLAKE3, sea el fichero de 1 KB o de 500 GB.

Lo que ahorra no es la lectura, sino **tener los dos ficheros en el mismo sitio** para compararlos.

## Por qué sirve para verificar

1. **Determinista**: el mismo contenido da el mismo hash en cualquier máquina.
2. **Efecto avalancha**: cambiar un bit cambia más o menos la mitad de los bits del hash.
3. **Colisiones casi imposibles**: 1 entre 2²⁵⁶ (≈10⁷⁷) por accidente. Es más probable un fallo de RAM durante una comparación byte a byte.

Si los hashes coinciden, los ficheros son idénticos a efectos prácticos. Si difieren, hay al menos un bit distinto.

## Ventajas frente a comparar byte a byte

- **Copia remota**: cada lado calcula su hash y se comparan 64 caracteres.
- **Verificación diferida**: se guarda el hash hoy y se comprueba el backup dentro de un año (bit rot).
- **Descargas**: se compara con el hash publicado.
- **Manifiestos**: `sha256sum -c manifiesto.sha256`.

## Tipos

| Tipo | Uso | Nota |
|---|---|---|
| CRC32 | Errores de transmisión | Rápido, 32 bits, se puede falsificar |
| xxHash3 / XXH128 | Integridad sin adversario | Muy rápido (decenas de GB/s), no criptográfico |
| MD5 / SHA-1 | Corrupción accidental | Rotos frente a un atacante |
| SHA-256 | Integridad y seguridad | El estándar; compatible con todo |
| BLAKE3 | Igual que SHA-256 | Mucho más rápido y paralelizable |

## Trampas que el copiador debe evitar

- **Verificar contra la caché**: si se relee el destino justo después de escribirlo, el sistema puede servirlo desde la RAM. Hay que releer sin caché (`O_DIRECT` / `F_NOCACHE` / `FILE_FLAG_NO_BUFFERING`), o vaciarla.
- **Origen ya corrupto**: el hash solo garantiza una copia fiel de lo que se leyó.
- **Hash por el mismo canal**: no protege frente a un atacante si no está firmado.

## ¿Se puede reconstruir un fichero desde su hash?

No.

- **Palomar**: hay 2²⁵⁶ hashes y muchísimos más ficheros posibles, así que cada hash corresponde a infinidad de ficheros.
- **Funciones de un solo sentido**: no hay atajo matemático para invertirlas.
- **Excepción**: entradas pequeñas o predecibles (contraseñas, PIN) se adivinan por fuerza bruta. El hash solo confirma el acierto.

**Para reparar** hace falta redundancia, no un hash: PAR2, Reed-Solomon / erasure coding, RAID o espejo con checksums (ZFS, Btrfs). El checksum detecta el daño; la redundancia lo repara.

### Idea para Copyza

Opción de generar **registros de recuperación** (estilo PAR2, con un % configurable) para copias de archivo a largo plazo. Así el usuario podría reparar, no solo detectar.
