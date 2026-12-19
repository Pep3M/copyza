# Comparativas

Cómo se mide Copyza frente a otros copiadores y con qué resultados. Las cifras solo valen si se pueden repetir: el corpus es determinista y cada resultado guarda la máquina, el sistema y las opciones con que se midió.

## Corpus

`copyza-bench corpus` genera cinco conjuntos. Con la misma semilla y escala, los bytes son idénticos en Linux, macOS y Windows (solo usa aritmética entera e IEEE básica). El test `huella_estable_entre_sistemas` lo comprueba en la CI de las tres plataformas.

| Conjunto | A escala 1 | Qué mide |
|---|---|---|
| `grandes` | 3 ficheros, 4 GiB (imagen de disco, vídeo y registro de texto) | Límite secuencial del disco |
| `pequenos` | 100 000 ficheros de 0,5 a 16 KiB en 100 carpetas | Coste por fichero: metadatos, apertura y cierre |
| `mezcla` | 10 000 ficheros de 0 B a 256 MiB, nombres Unicode, un nombre de 254 bytes, una ruta de más de 260 caracteres y 50 carpetas vacías | Caso doméstico real y casos límite |
| `video` | 30 clips de 50 a 400 MiB, incompresibles | Carpeta de cámara o móvil |
| `codigo` | 30 000 ficheros de texto en un árbol de profundidad 2 a 8 y 5 000 objetos de `.git` | Proyectos y `node_modules` |

Compresibilidad con zstd -3: texto 3,7×, binario 2,0×, vídeo 1,0× y árbol de código 3,1×. Sirve para la Fase 5, cuando se decida cuándo comprimir.

## Método

- El destino no existe antes de cada copia; la herramienta lo crea.
- **El tiempo incluye `sync`** (Linux y macOS): sin él, quien deja los datos en la caché parece más rápido de lo que es. Se puede desactivar con `--sin-sync`.
- **Caché fría** con `--vaciar-cache`: antes de cada copia se vacía la caché de páginas (`drop_caches` en Linux, `purge` en macOS) para que el origen se lea del disco. Eso necesita sudo sin contraseña. Si no lo hay, en Linux se recorre el origen y se llama a `posix_fadvise(POSIX_FADV_DONTNEED)` en cada fichero, sin root: los datos salen de la caché (comprobado con `fincore`), pero los metadatos (dentries, inodos y árboles de Btrfs) siguen en memoria, así que con muchos ficheros pequeños la medida es algo optimista. El JSON guarda el método en `metodo_cache` (`drop_caches`, `purge`, `fadvise` o `ninguno`). En Windows no hay equivalente fiable: se mide con caché caliente o reiniciando entre tandas.
- Tras cada copia se comprueba que el destino tenga las mismas entradas, carpetas vacías incluidas, y los mismos tamaños. Con `--verificar`, además se compara el contenido con BLAKE3. Una copia incompleta cuenta como fallo, no como tiempo.
- Se repite cada medida (3 veces por defecto) y se publica la mediana.
- **Btrfs y XFS**: el `cp` de coreutils ≥ 9 clona por defecto y casi no tarda nada. Por eso se miden aparte `cp` (con clonado) y `cp-sin-clonar` (`--reflink=never`).
- Origen y destino deberían estar en el disco que se quiere medir. Para medir copias entre discos, el corpus va en uno y `--destino` en el otro.

## Uso

```sh
cargo build --profile bench-release -p copyza-bench
B=target/bench-release/copyza-bench

$B herramientas                                   # qué copiadores hay instalados
$B corpus --dir ~/copyza-corpus                   # ~15 GiB; --escala 0.1 para una prueba rápida
$B run --corpus ~/copyza-corpus --destino ~/copyza-destino \
       --vaciar-cache --verificar --maquina "NVMe Crucial P3, Btrfs, Linux"
```

El resumen sale en Markdown por la salida estándar y el detalle, en JSON, en `bench-results/`.

El catálogo de copiadores está en [crates/copyza-bench/herramientas.toml](../crates/copyza-bench/herramientas.toml). Los marcados como `manual` (Explorador, Finder y TeraCopy) no se pueden cronometrar bien desde fuera: se miden con `--herramienta <nombre>` cuando lo permiten, o a mano, con cronómetro y tres repeticiones.

## Línea base (Fase 0)

| Máquina | Sistema | Herramientas | Estado |
|---|---|---|---|
| Portátil de desarrollo (NVMe Crucial P3, Btrfs) | Linux | cp, cp-sin-clonar, rsync, xcp 0.24.9, fcp 0.2.2 | Medida el 2026-12-19 |
| — | Windows | Robocopy, Robocopy /MT, FastCopy, TeraCopy, Explorador | Pendiente |
| — | macOS | cp, rsync, ditto, Finder | Pendiente |

### Linux: portátil de desarrollo (2026-12-19)

- **Máquina**: NVMe Crucial P3 1 TB (CT1000P3PSSD8, QLC) al 78 % de ocupación, LUKS + Btrfs con `compress=zstd:1` y `noatime`, 16 hilos, 27 GB de RAM, núcleo 7.3.6. Origen y destino en el mismo disco.
- **Método**: corpus a escala 1, `--vaciar-cache --verificar --repeticiones 3`, con `sync` incluido. Sin sudo, así que la caché se vació con **fadvise** (solo datos). Las 75 copias pasaron la verificación con BLAKE3, carpetas vacías y ruta larga de `mezcla` incluidas.
- **Ruido**: durante la medida otro proceso compilaba en la misma máquina (carga media de 11 a 13) y había presión de memoria (10 GB de swap en uso, parte en un fichero de swap del mismo disco). Las copias de datos tienen mucha dispersión; por eso se da el rango.
- coreutils 9.12, rsync 3.5.2. Detalle completo en [benchmarks/linux-2026-12-19.json](benchmarks/linux-2026-12-19.json).

| Conjunto | Herramienta | Mediana (s) | Rango (s) | MB/s | Ficheros/s |
|---|---|---:|---:|---:|---:|
| grandes (4 GiB, 3) | cp | 0,25 | 0,24–0,29 | 17 171 | 12 |
| | cp-sin-clonar | 33,62 | 11,44–38,55 | 128 | 0 |
| | rsync | 20,21 | 7,78–25,01 | 213 | 0 |
| | xcp | 0,43 | 0,32–0,48 | 10 039 | 7 |
| | fcp | 0,36 | 0,27–0,46 | 11 913 | 8 |
| pequenos (454 MiB, 100 000) | cp | 9,05 | 8,68–9,89 | 53 | 11 055 |
| | cp-sin-clonar | 26,76 | 26,73–27,39 | 18 | 3 737 |
| | rsync | 17,70 | 17,39–34,18 | 27 | 5 649 |
| | xcp | 5,07 | 4,47–5,09 | 94 | 19 726 |
| | fcp | 4,70 | 4,56–5,98 | 101 | 21 260 |
| mezcla (6,3 GiB, 10 002) | cp | 1,12 | 1,08–1,22 | 5 997 | 8 918 |
| | cp-sin-clonar | 38,06 | 15,99–48,87 | 177 | 263 |
| | rsync | 28,17 | 22,83–37,79 | 239 | 355 |
| | xcp | 0,60 | 0,57–0,73 | 11 204 | 16 662 |
| | fcp | 0,88 | 0,85–0,91 | 7 637 | 11 357 |
| video (4,9 GiB, 30) | cp | 0,06 | 0,05–0,09 | 83 000 | 471 |
| | cp-sin-clonar | 35,10 | 10,60–40,00 | 151 | 1 |
| | rsync | 32,44 | 12,73–37,50 | 163 | 1 |
| | xcp | 0,05 | 0,05–0,06 | 96 288 | 546 |
| | fcp | 0,06 | 0,05–0,07 | 86 963 | 494 |
| codigo (328 MiB, 35 000) | cp | 3,49 | 3,37–3,64 | 98 | 10 019 |
| | cp-sin-clonar | 11,11 | 10,81–11,14 | 31 | 3 150 |
| | rsync | 8,87 | 8,82–8,93 | 39 | 3 946 |
| | xcp | 1,77 | 1,75–1,83 | 194 | 19 777 |
| | fcp | 1,84 | 1,84–1,86 | 186 | 18 970 |

Los MB/s de las herramientas que clonan no son velocidad de disco: no se copia ni un byte de datos.

**Observaciones**

1. **En Btrfs, xcp y fcp también clonan.** Usan `copy_file_range`, y en el mismo Btrfs el núcleo lo convierte en un reflink aunque se pida `xcp --reflink=never` (xcp lo avisa). Sus cifras solo se comparan con `cp`, no con `cp-sin-clonar`. Con datos grandes, clonar es instantáneo (0,05-0,4 s para 4-6 GiB) y deja la comparación en un empate: Copyza solo puede igualarlo, lo que obliga a que el planificador de la Fase 1 clone siempre que origen y destino compartan sistema de ficheros.
2. **Con ficheros pequeños, el límite es el coste por fichero, no el disco.** Clonando no se mueven datos y aun así `cp` se queda en ~11 000 ficheros/s con un hilo; xcp y fcp, en paralelo, llegan a ~20 000 (1,8×). Copiando datos de verdad, `cp-sin-clonar` baja a 3 700/s y rsync a 5 600/s. Aquí está el margen principal de Copyza en Linux: lotes de metadatos con io_uring y paralelismo (Fase 2) deberían superar los 20 000 ficheros/s del mejor actual; si en Linux se aplica el mismo criterio que el §2 fija para Windows (1,5× sobre el mejor), la meta es ≥ 30 000 ficheros/s en `pequenos`.
3. **Copiando datos, el límite es la escritura del disco, y aquí es muy baja.** Una lectura fría de `video` con un hilo da ~690 MB/s, pero escribir 2,6 GB incompresibles con `fsync` da solo 105-180 MB/s. Las copias de datos (cp-sin-clonar, rsync) oscilan entre 110 y 550 MB/s según la repetición: el P3 es QLC, está al 78 %, y la caché SLC se agota y se recupera entre tandas. Además **este equipo no envía TRIM al SSD**: LUKS no tiene `allow-discards` (`discard_max_bytes` = 0 en dm-0), Btrfs no se monta con `discard` y `fstrim.timer` está desactivado. Conviene corregirlo antes de la medida de la Fase 2, o esas cifras medirán la recolección de basura del SSD y no el copiador.
4. **rsync escribe más rápido que `cp --reflink=never`** en datos (213 frente a 128 MB/s en `grandes`, 239 frente a 177 en `mezcla`) y en ficheros pequeños (5 600 frente a 3 700/s), pese a usar dos procesos. Dado el ruido de la escritura, la diferencia en datos no es concluyente; en ficheros pequeños sí lo es (rango estrecho).
5. **La compresión de Btrfs cuesta CPU al escribir.** Con `compress=zstd:1`, los datos compresibles (`grandes`, `mezcla`, `codigo`) se comprimen en la escritura, y el árbol `codigo` (3,1× con zstd) va casi igual de lento por fichero que `pequenos`. Copyza no puede saltárselo en una copia local, pero el indicador «qué limita la copia» (Fase 3) debería poder decir «CPU del sistema de ficheros» y no solo «disco».
6. **Pendiente de repetir en limpio**: sin compilaciones en paralelo, con TRIM activo y, si se puede, con `drop_caches` (sudo) para vaciar también los metadatos. Para medir el objetivo de §2 «fichero grande ≥ 95 % del límite del disco» hace falta además un segundo disco: en el mismo Btrfs todos los copiadores modernos clonan.

Notas de la tanda: `cargo install` deja xcp y fcp en `~/.cargo/bin`, que en esta máquina no está en el `PATH`; hubo que añadirlo para que `copyza-bench herramientas` los encontrase. Ninguna plantilla del catálogo necesitó cambios.
