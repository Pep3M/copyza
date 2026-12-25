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
- **El tiempo incluye `sync`** (Linux y macOS) o, en Windows, el vaciado de la caché de escritura del volumen de destino (`FlushFileBuffers` del volumen, como `Write-VolumeCache`; hace falta ser administrador y, si no, se avisa y se mide sin él): sin eso, quien deja los datos en la caché parece más rápido de lo que es. Se puede desactivar con `--sin-sync`; el JSON guarda el método en `metodo_sync`.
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

`copyza-bench perfil --origen <carpeta> --destino <disco a medir>` mide aparte el coste por fichero de cada operación del motor (escribir, sincronizar, estado, cada parte de los metadatos, renombrar, vaciar el volumen), con 1 y 8 hilos: sirve donde no hay `strace` ni `perf` (Windows).

Para medir en otras máquinas (Windows, macOS, HDD, USB o entre dos discos) está el [protocolo](benchmarks/protocolo.md), con los comandos de cada caso y qué devolver. En la CI, el flujo manual «Comparativas» ([bench.yml](../.github/workflows/bench.yml)) corre copyza-bench en los tres sistemas (ver «Fase 2 en la CI»).

**Los diarios y el historial de las copias medidas no van a los del usuario.** Las entradas de Copyza del catálogo llevan `--diarios {diarios}`: copyza-bench lo cambia por una carpeta propia junto a la de estado (en Linux, `~/.local/state/copyza-bench/diarios-<pid>`, en el mismo disco que la de Copyza, así que el diario cuesta lo mismo), que vacía tras cada copia. Hasta el 2026-12-24 no era así, y cada tanda dejaba una entrada por copia en la pestaña Registro del usuario (y un diario por cada copia cortada). En un catálogo propio, añadir `--diarios {diarios}` a cada `copyza cp`; para las copias a mano con la CLI, `--diarios <carpeta temporal>` o `HOME` y `XDG_STATE_HOME` temporales.

El catálogo de copiadores está en [crates/copyza-bench/herramientas.toml](../crates/copyza-bench/herramientas.toml). Los marcados como `manual` (Explorador, Finder y TeraCopy) no se pueden cronometrar bien desde fuera: se miden con `--herramienta <nombre>` cuando lo permiten, o a mano, con cronómetro y tres repeticiones.

## Línea base (Fase 0)

| Máquina | Sistema | Herramientas | Estado |
|---|---|---|---|
| Portátil de desarrollo (NVMe Crucial P3, Btrfs) | Linux | cp, cp-sin-clonar, rsync, xcp 0.24.9, fcp 0.2.2 | Medida el 2026-12-19; Copyza, el 2026-12-20 y el 2026-12-21 (ver abajo) |
| Máquina Windows del usuario | Windows | Robocopy, Robocopy /MT, FastCopy, TeraCopy, Explorador | Pendiente: caso 6 del [protocolo](benchmarks/protocolo.md). En la CI solo Robocopy (ver «Fase 2 en la CI») |
| Máquina macOS del usuario | macOS | cp, rsync, ditto, Finder | Pendiente: caso 6 del [protocolo](benchmarks/protocolo.md). En la CI, cp, rsync y ditto |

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

## Copyza al cerrar la Fase 1

### Linux: portátil de desarrollo (2026-12-20)

- **Máquina y método**: los mismos de la línea base (NVMe Crucial P3 QLC al 82 %, LUKS + Btrfs `compress=zstd:1`, sin TRIM, caché vaciada con fadvise porque no hay sudo), corpus a escala 1 sin regenerar, `--vaciar-cache --verificar --repeticiones 3`, `sync` incluido. Copyza en release (`cargo build --release -p copyza-cli`, commit 6d2427b), coreutils 9.12, rsync 3.5.2, xcp 0.24.9 y fcp 0.2.2. Las 120 copias pasaron la verificación con BLAKE3.
- **Variantes de Copyza** (en el [catálogo](../crates/copyza-bench/herramientas.toml)): `copyza` (valores por defecto: clona si puede y relee sin caché lo copiado por flujo), `copyza-sin-verificar` (`--verificar=ninguna`) y `copyza-verificar-completa` (`--verificar`, que relee sin caché origen y destino también de los clonados). **No hay `copyza-sin-clonar`**: la CLI no tiene una opción para no clonar, así que el camino de datos propio (lectura única con BLAKE3 y relectura sin caché) no se pudo medir frente a `cp-sin-clonar` y rsync.
- **Ruido**: la tanda empezó con carga 1,85 y sin otros agentes, pero durante la medida la carga de 1 minuto fue de 4 a 33 (mediana 10,6). La mayor parte la ponen las propias herramientas: cada hilo esperando en `fsync` o en E/S cuenta como carga (los 8 ejecutores de Copyza pasan casi todo el tiempo así), y entre copias Btrfs borra el destino anterior en segundo plano. Había además un gestor de descargas activo y 10 GB de swap en uso. Como en la línea base, las copias de datos de `cp-sin-clonar` y rsync varían hasta 4× entre repeticiones (caché SLC del QLC); las de Copyza, que clona, tienen rangos estrechos.
- Detalle completo en [benchmarks/linux-2026-12-20-fase1.json](benchmarks/linux-2026-12-20-fase1.json).

| Conjunto | Herramienta | Mediana (s) | Rango (s) | MB/s | Ficheros/s |
|---|---|---:|---:|---:|---:|
| grandes (4 GiB, 3) | copyza | 0,35 | 0,33–0,42 | 12 223 | 9 |
|  | copyza-sin-verificar | 0,35 | 0,34–0,35 | 12 365 | 9 |
|  | copyza-verificar-completa | 6,13 | 6,12–6,15 | 701 | 0 |
|  | cp | 0,25 | 0,22–0,29 | 17 357 | 12 |
|  | cp-sin-clonar | 20,55 | 8,91–36,17 | 209 | 0 |
|  | rsync | 13,54 | 8,07–17,56 | 317 | 0 |
|  | xcp | 0,30 | 0,27–0,32 | 14 429 | 10 |
|  | fcp | 0,35 | 0,27–0,39 | 12 308 | 9 |
| pequenos (454 MiB, 100 000) | copyza | 130,88 | 126,71–132,93 | 4 | 764 |
|  | copyza-sin-verificar | 127,26 | 122,51–130,03 | 4 | 786 |
|  | copyza-verificar-completa | 128,93 | 128,01–130,69 | 4 | 776 |
|  | cp | 8,79 | 8,76–9,09 | 54 | 11 377 |
|  | cp-sin-clonar | 24,67 | 24,53–27,50 | 19 | 4 054 |
|  | rsync | 17,51 | 17,42–17,52 | 27 | 5 713 |
|  | xcp | 4,43 | 4,29–4,50 | 107 | 22 586 |
|  | fcp | 3,79 | 3,70–3,94 | 126 | 26 398 |
| mezcla (6,3 GiB, 10 002) | copyza | 10,63 | 10,48–17,11 | 633 | 941 |
|  | copyza-sin-verificar | 10,55 | 10,44–11,44 | 637 | 948 |
|  | copyza-verificar-completa | 14,57 | 14,36–19,47 | 462 | 686 |
|  | cp | 1,45 | 1,32–1,58 | 4 629 | 6 884 |
|  | cp-sin-clonar | 28,88 | 20,79–48,26 | 233 | 346 |
|  | rsync | 27,52 | 22,62–30,00 | 244 | 363 |
|  | xcp | 0,56 | 0,49–0,57 | 12 099 | 17 993 |
|  | fcp | 0,51 | 0,51–0,54 | 13 124 | 19 517 |
| video (4,9 GiB, 30) | copyza | 0,18 | 0,16–0,18 | 30 004 | 170 |
|  | copyza-sin-verificar | 0,16 | 0,16–0,17 | 32 583 | 185 |
|  | copyza-verificar-completa | 4,21 | 4,19–4,27 | 1 255 | 7 |
|  | cp | 0,06 | 0,06–0,12 | 93 410 | 530 |
|  | cp-sin-clonar | 23,64 | 7,92–25,02 | 224 | 1 |
|  | rsync | 17,94 | 17,62–34,44 | 295 | 2 |
|  | xcp | 0,05 | 0,04–0,05 | 107 070 | 608 |
|  | fcp | 0,04 | 0,04–0,05 | 119 956 | 681 |
| codigo (328 MiB, 35 000) | copyza | 38,91 | 37,42–41,58 | 9 | 900 |
|  | copyza-sin-verificar | 46,61 | 42,83–47,28 | 7 | 751 |
|  | copyza-verificar-completa | 43,42 | 43,20–48,05 | 8 | 806 |
|  | cp | 3,38 | 3,36–3,41 | 102 | 10 345 |
|  | cp-sin-clonar | 10,17 | 10,17–10,50 | 34 | 3 441 |
|  | rsync | 7,54 | 7,29–7,98 | 46 | 4 642 |
|  | xcp | 1,67 | 1,55–1,69 | 206 | 21 021 |
|  | fcp | 1,37 | 1,28–1,63 | 252 | 25 612 |

**Observaciones**

1. **Clona siempre en Btrfs, como se quería.** En `grandes` y `video` empata con `cp`, xcp y fcp (0,16-0,35 s para 4-5 GiB). Los 0,1 s que pierde en `video` son el coste fijo de arrancar (diario en redb, escaneo y un `fsync` por cada uno de los 30 ficheros).
2. **Con muchos ficheros es entre 12 y 35 veces más lento que los demás: ~800-950 ficheros/s** en `pequenos`, `codigo` y `mezcla`, frente a 10 000-11 000 de `cp` y 18 000-26 000 de xcp y fcp, que también clonan. Queda incluso por debajo de los que copian datos (`cp-sin-clonar` 4 054/s, rsync 5 713/s). **La causa es el `fsync` de cada fichero** que exige la Fase 1 (paso 5 de §3.1 de [fase1](diseno/fase1.md); `sincronizar: true` siempre en `ejecutor.rs`): en Btrfs cada `fsync` confirma el árbol de registro y vacía la caché del disco, unos 8-10 ms, y los 8 ejecutores se pasan la copia esperándolo. Pruebas que lo confirman (no hay `perf` ni `strace` en la máquina, así que se usaron los eventos `--json` del motor y experimentos aislados):
   - En `codigo` con `--json`, los 8 ejecutores están siempre ocupados, la cola de ejecución llena (33 lotes), la de verificación vacía y el escáner 30 000 entradas por delante; el proceso gasta 26 s de CPU de sistema y 2 de usuario en 48 s.
   - Un script que clona `codigo` con 8 hilos (FICLONE a un temporal y renombrado) hace **835 ficheros/s con `fsync` por fichero y 8 254/s sin él**: la misma cifra que Copyza con y sin el `fsync`.
   - Con `syncfs` agrupado (uno tras escribir cada grupo de temporales y otro tras renombrarlos), el mismo script en `pequenos` hace 3 128/s con grupos de 256, 4 585/s con 1 024 y 5 157/s con 4 096, frente a 6 285/s sin sincronizar (el script en Python, con el GIL y una barrera por grupo, no pasa de ahí; xcp y fcp llegan a 22 000-26 000). Copiando datos en lugar de clonar: 754/s con `fsync` por fichero, 2 520/s con grupos de 256, 3 244/s con 4 096 y 4 727/s sin sincronizar. **Agrupar la sincronización recupera casi todo**: es la primera tarea de la Fase 2 (ver [diseno/fase2](diseno/fase2.md)).
3. **La verificación normal no cuesta nada aquí** porque todo se clona: `copyza` y `copyza-sin-verificar` empatan dentro del ruido (en `codigo` la variante sin verificar salió algo más lenta, lo que es ruido). La relectura de los ficheros copiados por flujo, que es lo que la verificación normal hace, queda sin medir hasta que haya `--sin-clonar`.
4. **La verificación completa** relee sin caché origen y destino de cada clonado: +5,8 s en `grandes` (8,6 GB leídos, ~1,4 GB/s), +4,0 s en `video` y +4 s en `mezcla`; en `pequenos` y `codigo` no se nota porque domina el `fsync`. En Btrfs, origen y destino clonados comparten los mismos bloques, así que la relectura completa lee dos veces los mismos sectores: comprueba las sumas de Btrfs y que el clonado apunta a lo correcto, no dos copias físicas.
5. **xcp y fcp siguen siendo la referencia con ficheros pequeños**: 22 600 y 26 400 ficheros/s en `pequenos` (algo más que en la línea base, con menos ruido). Es el objetivo de Copyza cuando clona.
6. **Carencias encontradas**: (a) la CLI no permite desactivar el clonado (`--sin-clonar` o `--estrategia`), lo que impide medir el camino de datos en el mismo disco; (b) no hay forma de elegir la sincronización desde la CLI (`Sincronizacion::Agrupada` existe en `copyza-core` pero se trata como `PorFichero`); (c) copyza-bench no recoge la CPU de las herramientas (`getrusage` de los hijos), que habría servido de perfil; (d) siguen sin TRIM (`discard_max_bytes` = 0 en dm-0 y `fstrim.timer` desactivado), sin sudo y sin un segundo disco, así que sigue sin poder medirse el objetivo «fichero grande ≥ 95 % del límite del disco».

## Fase 2

Comparativas del cierre de la Fase 2 ([diseno/fase2](diseno/fase2.md) §3.9 y §5.I): la tanda final en el portátil de desarrollo, la de la CI en los tres sistemas y lo que queda por medir en las máquinas del usuario, con el [protocolo](benchmarks/protocolo.md) para hacerlo.

### Linux: portátil de desarrollo (2026-12-21)

- **Máquina y método**: los mismos de la línea base y de la Fase 1 (NVMe Crucial P3 QLC al 82 %, LUKS + Btrfs `compress=zstd:1`, 16 hilos, núcleo 7.3.6), corpus a escala 1 sin regenerar, `--vaciar-cache --verificar`, `sync` incluido. **Sigue sin TRIM** (`discard_max_bytes` = 0 en dm-0, `fstrim.timer` desactivado) y sin sudo, así que la caché se vació con fadvise (solo datos). Copyza en release desde `main` 8e911e6 (paquetes A-H, renombrado por descriptor, `--limite` y hash repartido); coreutils 9.12, rsync 3.5.2, xcp 0.24.9 y fcp 0.2.2. Cada tanda, bajo el `flock` del cerrojo de medidas. Ninguna copia falló la verificación con BLAKE3 (165 + 135).
- **Dos tandas**:
  1. **Completa** (00:22-01:16): las 11 variantes sobre los 5 conjuntos, 3 repeticiones. Detalle en [benchmarks/linux-2026-12-21-fase2.json](benchmarks/linux-2026-12-21-fase2.json).
  2. **Tranquila** (01:19-01:58): `pequenos`, `codigo` y `mezcla`, sin `copyza-fichero` ni `copyza-verificar-completa`, con 5 repeticiones. Detalle en [benchmarks/linux-2026-12-21-fase2-tranquila.json](benchmarks/linux-2026-12-21-fase2-tranquila.json).
- **Carga** (`/proc/loadavg` cada 10 s): en la completa, de 5,6 a 57 (mediana 13,8); en la tranquila, de 2,5 a 19,9 (mediana 11,0). No había otros agentes ni compilaciones: la tanda tranquila empezó tras esperar a que la carga bajase de 3. La carga la ponen sobre todo las propias copias (hilos esperando E/S) y Btrfs borrando el destino anterior en segundo plano (hilos `kcryptd` y `btrfs-endio`); además había un gestor de descargas activo y 14 GB de swap en uso. Las copias **de datos** (`*-sin-clonar`, rsync, `copyza-flujo-sin-verificar`) varían de 2× a 4× entre repeticiones por el QLC sin TRIM; las que clonan tienen rangos estrechos, salvo donde se dice.

**Tanda completa** (mediana de 3). «Fase 1» y «Línea base» son las medianas en segundos de la misma herramienta en las tablas de arriba (2026-12-20 y 2026-12-19).

| Conjunto | Herramienta | Mediana (s) | Rango (s) | MB/s | Ficheros/s | CPU usr (s) | CPU sys (s) | Fase 1 (s) | Línea base (s) |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| grandes (4 GiB, 3) | **copyza** | 0,39 | 0,34–0,44 | 11 080 | 8 | 0,0 | 0,2 | 0,35 | — |
|  | copyza-sin-verificar | 0,35 | 0,34–0,35 | 12 358 | 9 | 0,0 | 0,2 | 0,35 | — |
|  | copyza-verificar-completa | 2,97 | 2,91–3,06 | 1 446 | 1 | 5,8 | 3,8 | 6,13 | — |
|  | copyza-fichero | 0,37 | 0,34–0,42 | 11 548 | 8 | 0,0 | 0,2 | — | — |
|  | copyza-sin-clonar | 18,82 | 8,00–32,48 | 228 | 0 | 5,4 | 6,7 | — | — |
|  | copyza-flujo-sin-verificar | 12,84 | 3,94–36,35 | 334 | 0 | 0,2 | 5,0 | — | — |
|  | cp | 0,24 | 0,23–0,25 | 17 626 | 12 | 0,0 | 0,1 | 0,25 | 0,25 |
|  | cp-sin-clonar | 9,92 | 4,24–16,99 | 433 | 0 | 0,0 | 2,8 | 20,55 | 33,62 |
|  | rsync | 9,14 | 7,35–19,82 | 470 | 0 | 2,3 | 5,5 | 13,54 | 20,21 |
|  | xcp | 0,24 | 0,23–0,25 | 17 847 | 12 | 0,0 | 0,1 | 0,30 | 0,43 |
|  | fcp | 0,24 | 0,22–0,24 | 17 970 | 13 | 0,0 | 0,1 | 0,35 | 0,36 |
| pequenos (454 MiB, 100 000) | **copyza** | 12,22 | 8,52–12,77 | 39 | 8 184 | 3,1 | 33,1 | 130,88 | — |
|  | copyza-sin-verificar | 7,60 | 7,58–7,96 | 63 | 13 162 | 3,8 | 36,8 | 127,26 | — |
|  | copyza-verificar-completa | 9,31 | 9,29–13,67 | 51 | 10 740 | 7,1 | 48,8 | 128,93 | — |
|  | copyza-fichero | 122,26 | 116,28–126,57 | 4 | 818 | 4,9 | 75,7 | — | — |
|  | copyza-sin-clonar | 12,66 | 12,32–12,80 | 38 | 7 897 | 6,3 | 38,9 | — | — |
|  | copyza-flujo-sin-verificar | 11,80 | 11,78–12,42 | 40 | 8 471 | 4,1 | 34,7 | — | — |
|  | cp | 8,87 | 8,85–9,24 | 54 | 11 272 | 0,6 | 7,7 | 8,79 | 9,05 |
|  | cp-sin-clonar | 29,18 | 24,94–35,61 | 16 | 3 426 | 1,3 | 15,8 | 24,67 | 26,76 |
|  | rsync | 18,54 | 18,24–20,26 | 26 | 5 394 | 2,8 | 19,2 | 17,51 | 17,70 |
|  | xcp | 6,16 | 4,87–7,30 | 77 | 16 231 | 1,6 | 15,1 | 4,43 | 5,07 |
|  | fcp | 9,00 | 6,95–9,69 | 53 | 11 109 | 1,3 | 20,5 | 3,79 | 4,70 |
| mezcla (6,3 GiB, 10 002) | **copyza** | 1,16 | 1,01–1,25 | 5 799 | 8 624 | 0,4 | 3,1 | 10,63 | — |
|  | copyza-sin-verificar | 1,08 | 1,06–1,14 | 6 204 | 9 226 | 0,4 | 3,0 | 10,55 | — |
|  | copyza-verificar-completa | 5,59 | 5,01–6,35 | 1 203 | 1 789 | 8,7 | 7,9 | 14,57 | — |
|  | copyza-fichero | 10,69 | 10,58–13,23 | 629 | 935 | 0,5 | 6,8 | — | — |
|  | copyza-sin-clonar | 22,98 | 14,30–38,72 | 293 | 435 | 9,5 | 20,0 | — | — |
|  | copyza-flujo-sin-verificar | 25,96 | 22,51–39,19 | 259 | 385 | 0,9 | 16,7 | — | — |
|  | cp | 1,08 | 1,05–1,10 | 6 212 | 9 238 | 0,1 | 0,8 | 1,45 | 1,12 |
|  | cp-sin-clonar | 37,76 | 26,09–38,93 | 178 | 265 | 0,2 | 6,3 | 28,88 | 38,06 |
|  | rsync | 16,25 | 15,93–18,27 | 414 | 616 | 3,6 | 10,6 | 27,52 | 28,17 |
|  | xcp | 0,57 | 0,56–0,75 | 11 876 | 17 661 | 0,2 | 1,3 | 0,56 | 0,60 |
|  | fcp | 0,57 | 0,46–0,59 | 11 819 | 17 576 | 0,1 | 1,6 | 0,51 | 0,88 |
| video (4,9 GiB, 30) | **copyza** | 0,43 | 0,39–0,51 | 12 406 | 70 | 0,0 | 0,2 | 0,18 | — |
|  | copyza-sin-verificar | 0,43 | 0,41–6,69 | 12 323 | 70 | 0,0 | 0,5 | 0,16 | — |
|  | copyza-verificar-completa | 3,12 | 3,10–3,13 | 1 693 | 10 | 7,2 | 2,4 | 4,21 | — |
|  | copyza-fichero | 0,32 | 0,18–0,35 | 16 481 | 94 | 0,0 | 0,1 | — | — |
|  | copyza-sin-clonar | 57,33 | 12,07–57,75 | 92 | 1 | 7,4 | 9,1 | — | — |
|  | copyza-flujo-sin-verificar | 45,63 | 38,74–56,21 | 116 | 1 | 0,4 | 6,8 | — | — |
|  | cp | 0,10 | 0,06–0,10 | 52 123 | 296 | 0,0 | 0,0 | 0,06 | 0,06 |
|  | cp-sin-clonar | 58,09 | 54,65–62,36 | 91 | 1 | 0,0 | 3,3 | 23,64 | 35,10 |
|  | rsync | 44,50 | 23,80–52,97 | 119 | 1 | 2,6 | 6,9 | 17,94 | 32,44 |
|  | xcp | 0,05 | 0,04–0,06 | 107 665 | 611 | 0,0 | 0,0 | 0,05 | 0,05 |
|  | fcp | 0,05 | 0,05–0,05 | 103 991 | 590 | 0,0 | 0,1 | 0,04 | 0,06 |
| codigo (328 MiB, 35 000) | **copyza** | 5,80 | 3,81–7,17 | 59 | 6 033 | 1,8 | 13,1 | 38,91 | — |
|  | copyza-sin-verificar | 3,77 | 3,77–3,95 | 91 | 9 285 | 1,9 | 12,8 | 46,61 | — |
|  | copyza-verificar-completa | 4,85 | 4,82–5,53 | 71 | 7 222 | 3,3 | 17,7 | 43,42 | — |
|  | copyza-fichero | 41,03 | 39,93–43,36 | 8 | 853 | 1,9 | 23,9 | — | — |
|  | copyza-sin-clonar | 7,30 | 7,11–7,35 | 47 | 4 792 | 2,7 | 14,2 | — | — |
|  | copyza-flujo-sin-verificar | 6,70 | 6,61–7,53 | 51 | 5 224 | 1,9 | 12,6 | — | — |
|  | cp | 3,35 | 3,31–3,44 | 103 | 10 452 | 0,2 | 2,9 | 3,38 | 3,49 |
|  | cp-sin-clonar | 10,25 | 10,06–10,41 | 34 | 3 416 | 0,5 | 5,9 | 10,17 | 11,11 |
|  | rsync | 7,77 | 7,65–8,31 | 44 | 4 505 | 1,4 | 7,6 | 7,54 | 8,87 |
|  | xcp | 1,61 | 1,58–1,66 | 214 | 21 743 | 0,5 | 4,7 | 1,67 | 1,77 |
|  | fcp | 1,35 | 1,31–1,37 | 254 | 25 869 | 0,4 | 5,7 | 1,37 | 1,84 |

**Tanda tranquila** (mediana de 5):

| Conjunto | Herramienta | Mediana (s) | Rango (s) | MB/s | Ficheros/s | CPU usr (s) | CPU sys (s) | Fase 1 (s) | Línea base (s) |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| pequenos (454 MiB, 100 000) | **copyza** | 12,07 | 10,58–15,57 | 39 | 8 286 | 3,4 | 32,9 | 130,88 | — |
|  | copyza-sin-verificar | 7,77 | 7,57–8,24 | 61 | 12 878 | 4,0 | 34,6 | 127,26 | — |
|  | copyza-sin-clonar | 13,24 | 11,94–13,64 | 36 | 7 552 | 6,3 | 40,4 | — | — |
|  | copyza-flujo-sin-verificar | 12,72 | 11,44–13,51 | 37 | 7 860 | 4,1 | 35,9 | — | — |
|  | cp | 9,07 | 8,87–9,24 | 52 | 11 025 | 0,6 | 7,7 | 8,79 | 9,05 |
|  | cp-sin-clonar | 24,84 | 24,74–30,10 | 19 | 4 026 | 1,3 | 15,0 | 24,67 | 26,76 |
|  | rsync | 17,20 | 17,11–25,57 | 28 | 5 815 | 2,7 | 18,7 | 17,51 | 17,70 |
|  | xcp | 4,45 | 4,24–4,78 | 107 | 22 489 | 1,4 | 13,5 | 4,43 | 5,07 |
|  | fcp | 3,73 | 3,50–3,90 | 127 | 26 783 | 1,0 | 15,0 | 3,79 | 4,70 |
| mezcla (6,3 GiB, 10 002) | **copyza** | 1,14 | 1,09–1,16 | 5 886 | 8 753 | 0,4 | 3,0 | 10,63 | — |
|  | copyza-sin-verificar | 1,22 | 1,07–1,30 | 5 525 | 8 217 | 0,4 | 3,0 | 10,55 | — |
|  | copyza-sin-clonar | 34,37 | 16,87–64,99 | 196 | 291 | 9,6 | 20,4 | — | — |
|  | copyza-flujo-sin-verificar | 39,45 | 28,45–42,51 | 170 | 254 | 1,0 | 15,9 | — | — |
|  | cp | 1,07 | 1,06–1,11 | 6 310 | 9 383 | 0,1 | 0,8 | 1,45 | 1,12 |
|  | cp-sin-clonar | 25,97 | 18,31–40,86 | 259 | 385 | 0,2 | 6,5 | 28,88 | 38,06 |
|  | rsync | 26,13 | 17,20–30,38 | 257 | 383 | 3,6 | 10,9 | 27,52 | 28,17 |
|  | xcp | 0,64 | 0,60–0,67 | 10 550 | 15 689 | 0,1 | 1,3 | 0,56 | 0,60 |
|  | fcp | 0,57 | 0,51–0,64 | 11 790 | 17 532 | 0,1 | 1,6 | 0,51 | 0,88 |
| codigo (328 MiB, 35 000) | **copyza** | 3,33 | 3,12–3,80 | 103 | 10 504 | 1,7 | 12,0 | 38,91 | — |
|  | copyza-sin-verificar | 3,23 | 3,15–3,53 | 106 | 10 828 | 1,7 | 12,1 | 46,61 | — |
|  | copyza-sin-clonar | 6,86 | 6,72–7,20 | 50 | 5 103 | 2,7 | 14,3 | — | — |
|  | copyza-flujo-sin-verificar | 6,72 | 6,21–7,33 | 51 | 5 211 | 1,9 | 13,1 | — | — |
|  | cp | 3,38 | 3,34–3,59 | 102 | 10 350 | 0,2 | 2,9 | 3,38 | 3,49 |
|  | cp-sin-clonar | 10,28 | 10,10–11,06 | 33 | 3 404 | 0,5 | 5,9 | 10,17 | 11,11 |
|  | rsync | 7,64 | 7,52–7,69 | 45 | 4 583 | 1,4 | 7,7 | 7,54 | 8,87 |
|  | xcp | 1,55 | 1,53–1,60 | 222 | 22 593 | 0,5 | 4,7 | 1,67 | 1,77 |
|  | fcp | 1,36 | 1,28–1,43 | 253 | 25 778 | 0,4 | 5,6 | 1,37 | 1,84 |

**Observaciones**

1. **La sincronización agrupada era la palanca.** Con muchos ficheros Copyza pasa de 764 a ~8 200 ficheros/s en `pequenos` (×10,8), de 900 a 6 000-10 500 en `codigo` y de 941 a ~8 700 en `mezcla` (×9,3). `copyza-fichero` (`--sincronizacion fichero`, el comportamiento de la Fase 1) sigue en 818/s, 853/s y 935/s: la misma cifra de entonces. En `mezcla` y `codigo` (tanda tranquila) Copyza ya empata con `cp`, que clona con un hilo y sin sincronizar ni verificar.
2. **La «anomalía» de la verificación normal en `pequenos` era un artefacto de la tanda** (aclarado el 2026-12-21, ver «Revisión de la verificación normal» más abajo). `copyza` tardó 12,1-12,2 s y `copyza-sin-verificar` 7,6-7,8 s con la misma CPU, pero clonando los dos hacen el mismo trabajo (el código solo difiere en crear objetos de hash que no se usan). La diferencia la ponía el orden: copyza-bench medía las repeticiones seguidas por herramienta, y `copyza` era siempre la primera de cada conjunto, justo después de que otras herramientas escribieran GiB. Ese rato el QLC sigue ocupado por dentro (sin que `/proc/diskstats` lo vea) y la primera copia lo paga.
3. **xcp y fcp siguen siendo el doble de rápidos con ficheros pequeños** (22 500 y 26 800/s en `pequenos`, 22 600 y 25 800/s en `codigo`): escriben el nombre final directamente, sin temporal, renombrado, verificación ni `fsync`. El techo de Copyza en este Btrfs, sin ningún `fsync`, es de unos 13 000/s ([07-camino-por-fichero](investigacion/07-camino-por-fichero.md)): Btrfs creando, clonando y renombrando. La palanca siguiente (temporal sin nombre, `O_TMPFILE` + `linkat`) está en la Fase 6 del plan. La tanda completa muestra cuánto pesa la carga: fcp hizo 11 100/s en `pequenos` (rango 7,0-9,7 s) frente a 26 800/s en la tranquila.
4. **Camino de datos propio** (`--estrategia flujo`, nuevo en esta fase): 7 550-7 900 ficheros/s en `pequenos`, **1,3-1,5× rsync** (5 400-5 800/s) y 1,9-2,3× `cp-sin-clonar`, pero por debajo de la meta de 8 400/s (90-94 %). En `codigo`, 4 800-5 100/s frente a 4 500-4 600 de rsync (1,1×). Con ficheros grandes manda el disco: `grandes`, `video` y `mezcla` van de 13 a 57 s con rangos de 3-4× para todos los que copian datos, y ninguna diferencia entre Copyza, `cp-sin-clonar` y rsync es significativa aquí. Las medidas fiables del flujo con ficheros grandes son las de tmpfs del §5.G de [fase2](diseno/fase2.md) (`grandes` 2,46 s, el 57 % de `dd` leyendo).
5. **La verificación normal en el flujo cuesta poco**: `copyza-sin-clonar` frente a `copyza-flujo-sin-verificar` es +4 % en `pequenos` (13,24 frente a 12,72 s), +2-9 % en `codigo` y dentro del ruido en `mezcla` (en las dos tandas sale con signo contrario). Cumple el ≤ 15 % del §2. A cambio, la CPU de usuario sube de 4,1 a 6,3 s en `pequenos` y de 1 a 9,6 s en `mezcla` (el BLAKE3 de la relectura).
6. **Verificación completa**, con el hash repartido y la relectura con bloques de 8 MiB: `grandes` 2,97 s (6,13 en la Fase 1), `video` 3,12 s (4,21) y `mezcla` 5,59 s (14,57).
7. **CPU**: clonando `pequenos`, Copyza gasta 33 s de sistema frente a 7,7 de `cp` y 13,5-15 de xcp y fcp (8 hilos, temporal, renombrado y `syncfs`), y 3-4 s de usuario frente a 0,6. En el flujo, el usuario es el hash (6,3 s con verificación, 4,1 sin ella).
8. **El coste fijo con pocos ficheros subió**: `video` (30 ficheros clonados) tarda 0,43 s frente a 0,18 s en la Fase 1 y 0,05-0,10 s de cp, xcp y fcp; `grandes`, 0,39 frente a 0,35 s. Probablemente el `syncfs` del volumen (vacía todo lo pendiente del sistema de ficheros, incluido lo que deja el borrado del destino anterior) cuesta más que 30 `fsync` sueltos; `copyza-fichero` hace 0,32 s. Es una diferencia de décimas, sin efecto con muchos ficheros.

### Revisión de la verificación normal en `pequenos` (2026-12-21)

En la tanda de la Fase 2, `copyza` (verificación normal) tardó 12,1 s en `pequenos` y `copyza-sin-verificar` 7,7 s, aunque los dos clonan todo y el verificador no hashea nada clonado. La causa no estaba en Copyza:

- **El código hace lo mismo** con y sin verificación al clonar. Los eventos de progreso de las dos variantes son iguales: el cuello de botella son los verificadores renombrando (`cola_verificacion` llena), no la sincronización (`cola_sincronizacion` ronda los 9 000 en las dos). Medidas a mano, en un orden y en el contrario (carga 6-10): `copyza` 8,57/7,53/7,54 s frente a 7,70/7,76/7,71 s; y 7,76/7,61/7,44 s frente a 7,49/7,52/7,80 s.
- **Lo pone el disco**: tras escribir 8 GiB (carga 10-11), copias seguidas de `pequenos` alternando las dos variantes tardaron 15,43 s (sin verificar), 12,17, 9,81, 7,44, 7,59 y 7,76 s, con una latencia de escritura de 51,6, 37,6, 16,0, 0,05, 0,11 y 1,8 ms al empezar. El QLC sigue vaciando su caché SLC un minuto después de las escrituras masivas, y la primera copia lo paga sea cual sea su verificación.
- **Por qué siempre `copyza`**: copyza-bench medía todas las repeticiones de una herramienta seguidas y `copyza` era la primera de cada conjunto, justo después de las herramientas que habían escrito GiB en el conjunto anterior. En los JSON publicados `copyza` va de 8,5 a 15,6 s y `copyza-sin-verificar`, de 7,6 a 8,2 s.

**Arreglo** (copyza-bench): las repeticiones se intercalan ronda a ronda, girando quién empieza (`calma::orden`), y antes de cada copia una sonda escribe 256 KiB con `fdatasync` en el destino hasta que la latencia vuelve a su mínimo (como mucho 90 s; se apaga con `--sin-esperar-disco`). La espera queda en el JSON (`espera_disco_s`, `latencia_disco_ms`).

**Tanda nueva** (5 repeticiones intercaladas, caché del origen expulsada con fadvise, comprobación con BLAKE3, carga 4,1-6,9; [JSON](benchmarks/linux-2026-12-21-verificacion.json)):

| Herramienta | Mediana | Ficheros/s | Rango |
|---|---:|---:|---|
| copyza (verificación normal) | 7,87 s | 12 705 | 7,50-12,28 s |
| copyza-sin-verificar | 7,78 s | 12 846 | 7,52-7,84 s |
| cp | 8,93 s | 11 197 | 8,65-9,71 s |

Empatan dentro del ruido. Queda una repetición lenta de `copyza` (12,28 s) aun con la sonda: el QLC tiene momentos lentos que la latencia de escritura no anticipa del todo, y por eso se toma la mediana.

### Fase 2 en la CI (2026-12-21)

Flujo manual «Comparativas» ([bench.yml](../.github/workflows/bench.yml)): copyza-bench con el corpus a **escala 0,1** (10 000 ficheros en `pequenos`, 3 500 en `codigo`) y 3 repeticiones, sobre el disco del runner y sobre volúmenes de otros sistemas de ficheros creados en el propio runner. Los runners son máquinas virtuales con discos compartidos: **solo valen las comparaciones dentro de la misma fila**, nunca las cifras absolutas, y las diferencias de menos del 20-30 % no son significativas. Run de referencia: [50739861771](https://github.com/Pep3M/copyza/actions/runs/50739861771) (commit 8f4dde2); los JSON y las tablas de cada volumen están en sus artefactos `bench-linux`, `bench-macos` y `bench-windows` (se borran a los 90 días), y los binarios de los tres sistemas, en `binarios-*`.

- **Linux** (ubuntu-latest, núcleo 7.0 de Azure): ext4 del runner, e imágenes loop de 8 GiB con ext4, XFS (`reflink=1`), Btrfs, NTFS con el controlador del núcleo (`ntfs3`) y NTFS con `ntfs-3g` (FUSE). Caché vaciada con `drop_caches` (sudo).
- **macOS** (macos-latest, arm64): APFS del runner e imágenes `hdiutil` APFS y HFS+ con registro. Caché vaciada con `purge`.
- **Windows** (windows-latest): NTFS del runner y VHDX de 10 GiB en NTFS y **ReFS**. Caché caliente y, en este run, **sin vaciar al disco al terminar** (copyza-bench aún no lo hacía en Windows; ya lo hace, ver «Windows con ficheros pequeños» más abajo).

`pequenos`, ficheros por segundo (mediana de 3):

| Volumen | copyza | sin verificar | flujo | flujo sin verificar | `--sincronizacion fichero` | Referencias |
|---|---:|---:|---:|---:|---:|---|
| Linux, ext4 del runner | 3 463 | 6 006 | 3 523 | 6 047 | 2 160 | cp 3 372 · cp-sin-clonar 2 960 · rsync 3 759 |
| Linux, ext4 (loop) | 6 795 | 8 670 | 6 810 | 8 599 | 1 922 | cp 7 741 · cp-sin-clonar 6 317 · rsync 6 984 |
| Linux, XFS (loop) | 10 423 | 10 981 | 5 636 | 7 224 | 3 064 | cp 9 652 · cp-sin-clonar 4 976 · rsync 5 754 |
| Linux, Btrfs (loop) | 9 631 | 9 645 | 5 766 | 6 679 | 804 | cp 12 563 · cp-sin-clonar 5 890 · rsync 6 551 |
| Linux, NTFS `ntfs3` (loop) | 2 427 | 2 458 | 2 452 | 2 501 | 1 153 | cp 2 592 · cp-sin-clonar 2 439 · rsync 3 015 |
| Linux, NTFS `ntfs-3g` (loop) | 443 | 491 | 433 | 459 | 444 | cp 1 170 · cp-sin-clonar 1 053 · rsync 1 227 |
| macOS, APFS del runner | 3 332 | 3 659 | 1 260 | 3 631 | 1 525 | cp 2 776 · rsync 2 669 · ditto 2 377 |
| macOS, APFS (`hdiutil`) | 3 454 | 3 498 | 69 | 1 421 | 112 | cp 1 868 · rsync 1 618 · ditto 1 869 |
| macOS, HFS+ (`hdiutil`) | **falla** | 1 942 | **falla** | **falla** | **falla** | cp 2 271 · rsync 2 250 · ditto 2 410 |
| macOS, APFS del runner, rama `macos-hfs` | 2 164 | 2 185 | 1 666 | 2 216 | 875 | cp 1 737 · rsync 1 570 · ditto 1 335 |
| macOS, APFS (`hdiutil`), rama `macos-hfs` | 2 151 | 2 653 | 1 261 | 1 175 | 100 | cp 1 341 · rsync 1 587 · ditto 1 663 |
| macOS, HFS+ (`hdiutil`), rama `macos-hfs` | 1 129 | 1 191 | 765 | 1 042 | 175 | cp 1 050 · rsync 1 194 · ditto 1 278 |
| Windows, NTFS del runner | 287 | 347 | 279 | 451 | 283 | Robocopy 3 619 · Robocopy `/MT:16` 6 455 |
| Windows, NTFS (VHDX) | 157 | 224 | 180 | 242 | 182 | Robocopy 3 229 · Robocopy `/MT:16` 5 692 |
| Windows, ReFS (VHDX) | 153 | 190 | 170 | 214 | 188 | Robocopy 2 109 · Robocopy `/MT:16` 4 016 |

**Observaciones**

1. **Linux**: en XFS y Btrfs, donde clona, Copyza va a la par de `cp` (10 400 frente a 9 700/s en XFS; 9 600 frente a 12 600/s en Btrfs) y la sincronización agrupada multiplica por 1,6-12 la velocidad frente a `--sincronizacion fichero`. Copiando datos (`flujo`, y ext4 y NTFS, que no clonan), Copyza empata con rsync y `cp-sin-clonar` (0,9-1,2×): en estos discos virtuales manda el disco, y **el ≥ 1,5× rsync del §2 no se ve aquí**. Con `ntfs-3g` Copyza es 2,6× más lento que `cp` y rsync, con y sin verificación: el coste por fichero de FUSE con 8 hilos; queda anotado, no es un caso prioritario (`ntfs3` del núcleo va a la par).
2. **macOS**: en el APFS del runner Copyza clonando es 1,2× `cp` y 1,4× `ditto`. **La relectura sin caché era muy cara en macOS**: el flujo con verificación iba a 1 260/s frente a 3 631/s sin ella en el disco del runner, y en una imagen `hdiutil` a 69/s frente a 1 421/s. La causa era un `F_FULLFSYNC` por fichero antes de releer (vacía la caché del disco entero; en una imagen llega al disco del anfitrión). Sin él (rama `macos-hfs`, run [50758805143](https://github.com/Pep3M/copyza/actions/runs/50758805143), con otro runner y otro ruido: `cp` salió un 35-60 % más lento que en el de referencia), el flujo verificado frente al flujo sin verificar queda en 1,3× en el APFS del runner (6,0 frente a 4,5 s; antes 2,9×), 0,9× en la imagen APFS (7,9 frente a 8,5 s; antes 20×) y 1,4× en HFS+ (13,1 frente a 9,6 s). La verificación completa clonando en la imagen pasa de 31,2 a 7,1 s (de 321 a 1 417/s). `--sincronizacion fichero` sigue muy lento en las imágenes (100-175/s): ese es el `F_FULLFSYNC` de la sincronización de cada fichero, que es lo que pide esa opción.
3. **Windows: Copyza era 12-36 veces más lento que Robocopy con ficheros pequeños.** Robocopy copia `grandes` (400 MiB) en 0,01-0,14 s porque deja los datos en la caché, y copyza-bench, en Windows, no esperaba a que llegaran al disco; pero la causa principal era otra: en Windows no había sincronización agrupada (`copyza` y `--sincronizacion fichero` tardan lo mismo, 287 frente a 283/s) y cada ejecutor vaciaba su fichero a la vez que los demás. Corregido después en la rama `windows-pequenos`: ver «Windows con ficheros pequeños» a continuación.
4. **ReFS clona**: primera prueba del clonado en ReFS (`FSCTL_DUPLICATE_EXTENTS_TO_FILE`), que quedó sin probar en la Fase 1. En el primer run ([50727877039](https://github.com/Pep3M/copyza/actions/runs/50727877039)) `grandes` se copió en 0,12 s y `video` en 0,10 s frente a 3,2 y 2,7 s por flujo; en el segundo, con más ruido, salió entre 1,7 y 6,6 s. Todas las copias pasaron la comprobación con BLAKE3.
5. **HFS+ fallaba** (macOS, imagen `hdiutil` con `JHFS+`): todas las variantes de Copyza salvo `--verificar=ninguna` terminaban con error en la lectura de cada fichero (`Inappropriate ioctl for device`, `ENOTTY`), y la variante sin verificar rechazaba el nombre largo de `mezcla` («el nombre es demasiado largo») que `cp`, rsync y `ditto` sí copian. No se perdía nada, pero no copiaba. Causas: `SEEK_DATA`/`SEEK_HOLE` dan ENOTTY en HFS+ (XNU los atiende con un ioctl que HFS+ no implementa), y HFS+ limita los nombres a 255 unidades UTF-16 del nombre descompuesto, no a 255 bytes (ese nombre ocupa 314 bytes en NFD y 254 unidades). Arreglado en la rama `macos-hfs`: en el run 50758805143 ninguna copia de HFS+ falla, y el test `copia_dentro_de_hfs` lo comprueba en la CI de macOS con una imagen HFS+ de verdad.
6. **Orden físico en SSD** (criterio de F: igual y no más de un 3 % más lento): `copyza-orden-fisico` frente a `copyza-sin-orden-fisico` sale igual dentro del ruido en todos los volúmenes (p. ej., APFS del runner 2,71 frente a 2,65 s; XFS 0,93 frente a 1,19 s).

### Windows con ficheros pequeños (2026-12-21, rama `windows-pequenos`)

Dos runs del flujo «Comparativas» solo en Windows (`sistemas=windows`, `pequenos` y `codigo`, escala 0,1, 3 repeticiones), ahora con **la caché de escritura del volumen vaciada tras cada copia** para todas las herramientas (copyza-bench hace `FlushFileBuffers` del volumen; el runner es administrador). Antes: [50760271571](https://github.com/Pep3M/copyza/actions/runs/50760271571) (commit 3010227, el motor de `main`); después: [50778294738](https://github.com/Pep3M/copyza/actions/runs/50778294738) (commit 441fd2f). Defender: el runner tiene la protección en tiempo real **desactivada** (`RealTimeProtectionEnabled: False`), así que nada de lo que sigue es el antivirus.

**Causa** (perfil por fichero, `copyza-bench perfil`, en el NTFS del runner; µs por fichero con 1 y 8 hilos):

| Operación | 1 hilo | 8 hilos |
|---|---:|---:|
| Crear y escribir el temporal | 116 | 200 |
| Crear, escribir y `FlushFileBuffers` en el mismo handle (lo que hacía cada ejecutor) | 389 | **4 204** |
| `FlushFileBuffers` reabriendo, con los datos ya escritos | 251 | 482 |
| Renombrar con `MOVEFILE_WRITE_THROUGH` | 299 | 325 |
| Renombrar sin él | 61 | 151 |
| Un `FlushFileBuffers` del volumen para los 2 000 ficheros | 73 (repartido) | 64 (repartido) |
| Metadatos por defecto (fechas, atributos, DACL y flujos alternativos) | 155 | 107 |
| … de ellos, la DACL | 120 | 85 |

En Windows, `sincronizacion_volumen` devolvía `No`, así que no había sincronizador y cada ejecutor hacía `FlushFileBuffers` de su temporal **a la vez que los demás**: en NTFS, varios vaciados simultáneos de ficheros recién escritos cuestan unos 4,2 ms cada uno, diez veces más que en serie, y nada se reparte entre hilos. El renombrado con write-through añadía otros 0,3 ms que tampoco se reparten. Eso da los ~3,5 ms por fichero (unos 160-290/s) que se medían. ETW no se usó: el runner no tiene WPA ni xperf para analizar las trazas, y el perfil por fases basta para ver dónde se va el tiempo.

**Qué se cambió** (detalle en §3.1 de [diseno/fase2](diseno/fase2.md)): como administrador, sincronización agrupada con un vaciado del volumen por grupo y renombrados sin write-through (los hace duraderos el vaciado siguiente, como `syncfs` en Linux); sin administrador, cada temporal se vacía en el sincronizador, de uno en uno; y la DACL solo heredada no se vuelve a fijar en el destino.

Ficheros por segundo (mediana de 3). «Sin admin» es `copyza-sin-admin` (`COPYZA_WINDOWS_SIN_VOLUMEN=1`, lo que verá quien copie desde una ventana normal):

| Volumen | Conjunto | copyza antes | copyza después | sin admin | `--sincronizacion fichero` | Robocopy | Robocopy `/MT:16` | después frente a Robocopy / `/MT:16` |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| NTFS del runner | pequenos | 160 | **1 864** | 320 | 146 | 2 618 | 3 950 | 0,71 / 0,47 |
| NTFS del runner | codigo | 151 | **1 758** | 311 | 130 | 2 161 | 3 219 | 0,81 / 0,55 |
| NTFS (VHDX) | pequenos | 139 | **1 672** | 271 | 131 | 2 274 | 3 594 | 0,74 / 0,47 |
| NTFS (VHDX) | codigo | 129 | **1 529** | 280 | 122 | 1 870 | 2 992 | 0,82 / 0,51 |
| ReFS (VHDX) | pequenos | 130 | **1 348** | 830 | 123 | 1 515 | 2 386 | 0,89 / 0,56 |
| ReFS (VHDX) | codigo | 127 | **714** | 739 | 127 | 1 327 | 2 150 | 0,54 / 0,33 |

(Robocopy en el run de antes: 1 525-2 740/s sin `/MT` y 2 663-4 360/s con `/MT:16`, dentro del ruido del de después.)

- **Con administrador, de 12-19 veces más lento que Robocopy a 1,1-1,9 veces** (de 21-29 a 1,8-3 veces frente a `/MT:16`): Copyza pasa de 127-160 a 1 350-1 860 ficheros/s en `pequenos` (710-1 760 en `codigo`), con verificación y metadatos incluidos, y todas las copias pasaron la comprobación con BLAKE3. `--sincronizacion fichero` sigue como en la Fase 1 (122-146/s).
- **Sin administrador, solo el doble que antes** (270-320/s en NTFS, 740-830/s en ReFS): cada fichero sigue necesitando su `FlushFileBuffers`, y en el disco del runner cuesta ~3 ms con otros ficheros escribiéndose a la vez, aunque vayan de uno en uno. En un NVMe de verdad el vaciado cuesta mucho menos: hay que medirlo en la máquina del usuario (caso 4 del protocolo, que ya incluye `copyza-sin-admin`).
- Lo que queda con administrador: los metadatos (`copyza-sin-metadatos`, 2 107 frente a 1 864/s en `pequenos`), la relectura de la verificación (2 013/s sin verificar, por flujo) y crear y renombrar, que NTFS no reparte bien entre hilos en una misma carpeta (200 µs por fichero con 8 hilos frente a 116 con uno).

### Objetivos del §2 al cerrar la Fase 2

Estado: ✓ cumplido, **parcial**, ✗ no cumplido (con la causa) o **pendiente** (con lo que falta). Las medidas pendientes de las máquinas del usuario están en el [protocolo](benchmarks/protocolo.md).

| Objetivo | Meta | Medida | Estado |
|---|---|---|---|
| Fichero grande SSD→SSD ≥ 95 % del límite del disco | Copia entre dos discos frente a `dd` con `oflag=direct` | Aquí no hay segundo disco: en el mismo Btrfs se clona (0,39 s para 4 GiB). Con `--estrategia flujo` en el mismo disco, Copyza no queda por debajo de `cp-sin-clonar` de forma significativa (ruido del QLC de 3-4×; §5.G: ≥ `cp` en `grandes` y `video` con mediana de 5) | **Pendiente**: máquina del usuario, caso 1 del protocolo |
| 100 000 pequeños en NVMe ≥ 1,5× Robocopy `/MT` y FastCopy | Windows | En la CI (escala 0,1, vaciando la caché de escritura tras cada copia), como administrador Copyza va a 0,47 veces Robocopy `/MT:16` en `pequenos` (antes, 0,04) y a 0,71 veces Robocopy sin `/MT`; sin administrador, a 0,08 veces («Windows con ficheros pequeños») | **✗ en la CI**. La medida definitiva, pendiente en la máquina Windows del usuario (casos 4 y 6) |
| 100 000 pequeños copiando datos ≥ 1,5× el mejor que copie datos | ≥ 8 400/s aquí con `--estrategia flujo`; ≥ 1,5× rsync en ext4/XFS | 7 550-7 900/s aquí (1,3-1,5× rsync, 90-94 % de la meta). En la CI (escala 0,1), 0,9-1,2× rsync en ext4 y XFS. | **Parcial** |
| Clonar siempre que se pueda, y deprisa | `pequenos` ≥ 20 000/s; mínimo 11 400/s (igualar a `cp`) | Tanda intercalada del 2026-12-21: 12 700/s con la verificación normal (por defecto) y 12 850/s con `--verificar=ninguna`, frente a 11 200/s de `cp` (antes se publicó 8 200-8 300/s por defecto: artefacto de la tanda, observación 2). Techo de Btrfs sin `fsync`: ~13 000/s | **Parcial**: el mínimo ✓ también por defecto; la meta de 20 000/s, ✗ (techo de Btrfs con temporal y renombrado) |
| Muchos ficheros en HDD ≥ 2× TeraCopy (en Linux, ≥ 2× rsync) | HDD | Sin HDD aquí ni en la CI | **Pendiente**: máquina del usuario, caso 2 |
| Copia + verificación: verificación normal ≤ 15 % sobre `--verificar=ninguna` en el flujo | `pequenos` y `mezcla` con `--estrategia flujo` | +4 % en `pequenos`; en `mezcla`, dentro del ruido | ✓ |
| Cero pérdidas de datos | Batería de integridad en verde | En verde en las tres plataformas en cada paquete (A-H); ninguna copia de las tandas falló la verificación en Linux, Windows ni APFS. En HFS+ (CI de macOS) Copyza fallaba con error en vez de copiar, sin perder datos; arreglado en la rama `macos-hfs` (ver «Fase 2 en la CI», observación 5) | ✓ |

Criterios de los paquetes que quedaron sin cumplir o sin medir (detalle en §5 de [fase2](diseno/fase2.md) y en [07-camino-por-fichero](investigacion/07-camino-por-fichero.md)):

| Paquete | Criterio | Estado |
|---|---|---|
| A | `pequenos` clonando ≥ 11 400/s y `mezcla` ≥ 6 900/s | ✓ `mezcla` 8 600-8 750/s; `pequenos` 12 700/s por defecto y 12 850/s sin verificar (tanda intercalada del 2026-12-21; las 8 200-8 300/s anteriores eran un artefacto, observación 2) |
| A | `--estrategia flujo` ≥ 8 400/s en `pequenos` | ✗ 7 550-7 900/s |
| E | `pequenos` ≥ 20 000/s y `codigo` ≥ 18 000/s clonando | ✗ ~13 000 y ~10 500/s: techo de Btrfs |
| E | ≤ 12 llamadas al sistema por fichero clonado | ✓ 11,9 en Btrfs |
| E | io_uring solo con ≥ 10 % de mejora | ✓ medido y descartado (≤ 4,6 %) |
| F | Orden físico ≥ 1,5× en `pequenos` desde un HDD | **Pendiente**: máquina del usuario, caso 2 |
| G | Hacia tmpfs, ≥ 90 % de `dd` en `grandes` | ✗ 53 % con verificación y 67-70 % sin ella (2026-12-21, sin reserva previa en tmpfs; `dd` 1,72-1,86 s ese día). Techo de esta máquina: escribir 4,3 GB en tmpfs cuesta ~2,1 s y no escala con hilos (§5.G de [fase2](diseno/fase2.md)) |
| G | Aviso de caída de velocidad una vez en el QLC | ✓ aquí; **pendiente** en un USB real (caso 3) |
| H | Otro lector conserva ≥ 70 % de su velocidad con `--discreto` | ✗ 45-90 %, mediana ~61 % (antes 28-83 %, frenando ya sincronizaciones y metadatos). No medible en este QLC: con la copia parada del todo el lector sigue al 55-69 % (§5.H de [fase2](diseno/fase2.md)); **pendiente** con un disco no QLC o un HDD (caso 5) |
| D | Dos tareas sobre el mismo HDD se encadenan | ✓ con dobles en los tests; **pendiente** con un HDD real (caso 2) |

## Interfaz (Fase 3)

### Linux: portátil de desarrollo (2026-12-22)

Las metas son las de §1 de [diseno/fase3](diseno/fase3.md). Medido con [`crates/copyza-app/medir/medir.py`](../crates/copyza-app/medir/medir.py) (adaptado del `spikes/medir.py` del spike) sobre `copyza-app` en release (renderizador por software, el de por defecto), con el cerrojo de las medidas y la carga de 1 min por debajo de 1 al empezar cada fase. Para no robar el foco ni tocar la bandeja, el historial ni los ajustes del usuario, la ventana corre en un **sway sin pantalla** (1920×1080 a 60 Hz, renderizador pixman) con su propio bus de sesión (bandeja y notificaciones falsas de `humo/bandeja_falsa.py`, sin portal ni AT-SPI) y carpetas temporales. El arranque en caliente se repitió en el Hyprland de verdad (`--escritorio-real`: 10 ventanas que se cierran solas). Las copias van a 5 MB/s (`COPYZA_LIMITE`) para que duren toda la sesión; PSS en MiB de `/proc/<pid>/smaps_rollup`, CPU en % de un núcleo (`utime + stime` del hilo principal, que es el de la interfaz, y del hilo `copyza-puente`). Fluidez: duración de cada fotograma (del `RedrawRequested` de winit a la vuelta siguiente del bucle), latencia de la entrega del puente al final del primer fotograma que empieza después de aplicarla, e intervalo entre fotogramas con cambios; se instrumenta con `COPYZA_MEDIR=1` (`src/medir.rs`, sin coste si no se pide).

```sh
cargo build --release -p copyza-app -p copyza-cli -p copyza-bench
flock ~/copyza-bench/.cerrojo python3 crates/copyza-app/medir/medir.py --escritorio-real --salida linux.json
flock ~/copyza-bench/.cerrojo python3 crates/copyza-app/medir/medir.py --fases velocidad --destino /tmp/destino-velocidad
```

Estado: ✓ cumplido, ✗ no cumplido (con la causa y el siguiente paso) o **pendiente**. Windows y macOS: **sin medir**; se miden con el [protocolo](benchmarks/protocolo.md), caso 7 (P1 para arranque y memoria, P10 y P11 para la accesibilidad).

| Objetivo | Meta | Linux (este portátil) | Estado |
|---|---|---|---|
| Arranque | En caliente ≤ 200 ms (meta 150); en frío ≤ 400 ms; mediana de 10 | Caliente: **56 ms** sin pantalla (52-59), **64 ms** en Hyprland (62-151; las dos primeras, 111 y 151). Frío (binario y bibliotecas expulsados de la caché con `fadvise`): **91 ms** (79-106) | ✓. Windows y macOS: sin medir (P1) |
| Memoria en reposo | < 60 MB, mediana de 3 sesiones | **28,3 MiB** | ✓ |
| Memoria con una copia y el nivel 2 | < 70 MB | **64,1 MiB** (nivel 1: 63,4). La misma copia con la CLI ocupa 36,3 MiB: unos 34 MiB son búferes del motor (dos zonas anónimas de 12 y 16 MiB), no de la interfaz. Con la ventana oculta, 24-56 MiB según la tanda | ✓ (justo) |
| Memoria con 10 tareas | < 80 MB | **275,9 MiB** | ✗ **Causa**: el motor reserva ~25 MiB de búferes por tarea (lectores adelantados y bloques de 4-8 MiB), también con la copia frenada; la interfaz no pasa de su reposo. **Siguiente paso** (motor, Fase 6): un fondo de búferes común a todas las tareas de un proceso, o búferes proporcionales a la velocidad cuando hay límite |
| Memoria tras 100 copias | El reposo no crece más de 5 MB | Dejando abiertas las 100 tarjetas terminadas (lo que pasa si nadie las cierra): **+85 a +107 MiB**. Cerrando cada una al terminar: **+45 a +48 MiB**. Con `MALLOC_ARENA_MAX=2`: +65 MiB y **+4,0 MiB** | ✗ **Causa**: dos. (1) Las arenas de glibc: cada hilo del motor crea la suya y la memoria liberada no vuelve al sistema (~40 MiB de los 48). (2) Una tarea terminada conserva su `Tarea`, sus canales y su estado plegado hasta que se cierra la tarjeta (~0,6 MiB cada una). **Siguiente paso**: limitar las arenas al arrancar `copyza-app` (`mallopt(M_ARENA_MAX, 2)` en copyza-io, que es donde va el `unsafe`) y soltar la `Tarea` al recibir el `fin` conservando solo la instantánea; luego repetir la fase `cien` |
| CPU de la interfaz, nivel 1 | ≤ 2 % de un núcleo | **4,2 %** (proceso entero 8,8 %; la CLI con la misma copia, 4,8 %) | ✗ **Causa**: unos 18 fotogramas por segundo (dos por entrega a 10 Hz) de 3-4 ms cada uno con el renderizador por software; con «reducir movimiento» sigue igual (4,1 %), así que no es la animación de la barra. **Siguiente paso**: averiguar por qué cada entrega pinta dos veces (¿el título de la ventana, que cambia con el porcentaje?) y si el software repinta la ventana entera en vez de la zona cambiada |
| CPU de la interfaz, nivel 2 con gráfico | ≤ 4 % | **7,1 %** (sin movimiento, 7,2 %) | ✗ Misma causa, más el gráfico (`Path` que se rehace en cada tic). **Siguiente paso**: el de arriba y redibujar el gráfico a 2 Hz |
| CPU con la ventana oculta en la bandeja | ≤ 0,3 % | **0,0 %** (0,0-0,1 %) | ✓ |
| CPU sin copias | 0,0 % (ningún temporizador vivo) | **0,0 %**; tras 100 copias, 0,0 % | ✓ |
| CPU del puente | (§2.3) | < 0,1 % con una copia; 0,2 % con 10 | ✓ |
| El motor no pierde | ≥ 98 % de la velocidad de la CLI en `pequenos` y `grandes`, mediana de 5 intercaladas | Hacia tmpfs, caché caliente (copyza-bench, abajo). Duración según el motor (historial): **98,7 %** en `pequenos` (1,624 frente a 1,603 s) y **97,6 %** en `grandes` (2,293 frente a 2,237 s). De reloj, del `exec` a la salida: 93,7 % y 94,2 % | `pequenos` ✓; `grandes` ✗ por poco. **Causa**: la GUI paga ~0,1 s fijos (crear la ventana, esperar al primer fotograma para lanzar la copia, §2.5, y cerrar), que en copias de 2 s son el 5 %; en el motor quedan 56 ms en `grandes`, dentro de lo que varían las muestras (2,27-2,42 s). **Siguiente paso**: repetir con copias de 30 s o más (`grandes` hacia el disco o `--escala 4`) para separar el coste fijo del de régimen |
| Fluidez: latencia evento → fotograma | p99 ≤ 20 ms | p50 2,7 ms (nivel 1) y 4,6 ms (nivel 2); p99 (la peor de 3 sesiones) **16-28 ms** según la tanda: 17-22 ms en la última | ✗ al límite. **Causa**: el fotograma espera a la señal del compositor (60 Hz: hasta 16,7 ms) y luego pinta en 3-5 ms. **Siguiente paso**: medirlo en Hyprland con una copia (aquí solo se midió sin pantalla) y, si se confirma, pintar en cuanto llega la entrega sin esperar a la señal o aceptar como meta «un periodo de refresco + 5 ms» (decisión del usuario) |
| Fluidez: ningún fotograma > 100 ms | Durante una copia | Máximo **14,6 ms**; aplicar una instantánea, ≤ 0,7 ms | ✓ |
| Fluidez: intervalo entre fotogramas | p99 ≤ 1,2 × el periodo elegido (100 ms → 120 ms) | p50 100,6 ms; p99 **102,8-104,7 ms** | ✓ |
| Respuesta | Pausar o cancelar se ven en ≤ 100 ms; la cancelación termina en ≤ 1 s | Pulsando «Pausar todas» y «Cancelar todas» (sus callbacks), 5 sesiones: pausar se ve en 2,4 ms (máx. 3,3) y se pinta en 4,2 ms (4,6); reanudar, 3,4 ms (19,1); cancelar se ve en 2,8 ms (17,5) y se pinta en 4,2 ms (18,4); la cancelación termina en **17,5 ms** (19,6) | ✓ |
| Tiempo restante | Criterios del paquete B | Ver §7.B de [diseno/fase3](diseno/fase3.md): cumple en copias de velocidad estable, no en las que cambian de velocidad a mitad (caché SLC, `mezcla-3`) | ✗ en trazas reales; **decisión pendiente del usuario** |
| Accesibilidad | Rol y nombre, teclado, contraste AA, sin animaciones con «reducir movimiento»; Orca, Narrador y VoiceOver | Tests sin pantalla de K en verde (roles y nombres en español e inglés, contraste en claro y oscuro, «reducir movimiento» del ajuste y del sistema) | Tests ✓; **pendiente**: lectores de pantalla y «reducir movimiento» del sistema a mano (P10, P11) |
| Binario | Release sin símbolos ≤ 20 MiB | **27,6 MiB** (28 915 680 bytes; `.text`, 19,4 MB). Probado `opt-level = "s"` solo para copyza-app: 1,7 MB menos de `.text`, no basta | ✗ **Causa**: el paquete A cabía en 20 MiB con la ventana mínima; desde entonces la interfaz completa (el código que genera Slint de los `.slint` son 8,6 MB de Rust), historial, notificaciones, diálogos, vigilia y D-Bus. **Siguiente paso**: `cargo bloat --crates` con el perfil `bench-release` para ver qué pesa, y decidir entre `opt-level = "z"` en lo que no es camino caliente, quitar características de Slint o subir la meta |
| Idiomas | Cero cadenas sin traducir al inglés | Tests de cobertura del `.po` y del catálogo de Rust (paquete K) | ✓ |

**GUI frente a CLI** (`medir.py --fases velocidad`: copyza-bench con dos herramientas, `copyza cp ORIGEN DESTINO` y `copyza-app ORIGEN DESTINO` hasta que termina la copia, vía `medir/copia_gui.sh`; 5 repeticiones intercaladas; destino en tmpfs para que el ruido del disco no tape un 2 %):

| Conjunto | Herramienta | Mediana (s) | MB/s | Ficheros/s | CPU usr (s) | CPU sys (s) | Motor (s) |
|---|---|---:|---:|---:|---:|---:|---:|
| pequenos | copyza-cli | 1,64 | 290 | 61 076 | 5,85 | 10,77 | 1,603 |
| pequenos | copyza-app | 1,75 | 271 | 57 099 | 5,96 | 10,82 | 1,624 |
| grandes | copyza-cli | 2,27 | 1 892 | 1 | 4,11 | 5,40 | 2,237 |
| grandes | copyza-app | 2,41 | 1 783 | 1 | 4,37 | 5,60 | 2,293 |

**Observaciones.**

1. **Sin pantalla frente a Hyprland**: con el renderizador por software la aplicación pinta igual en los dos; lo que cambia es el compositor. El arranque en caliente sale 8 ms más lento en Hyprland (64 frente a 56 ms). El resto de cifras son sin pantalla; la CPU y la memoria de la aplicación no dependen del compositor, pero la latencia sí (su señal de fotograma).
2. **Arranque frente al spike**: 56-64 ms frente a 178-200 ms del spike con FemtoVG; es el renderizador por software (decisión del paquete A) y esperar a pintar para todo lo demás (§2.5).
3. **La memoria de una copia es del motor**: la ventana en reposo ocupa 28 MiB y una copia la sube a 63-64 MiB, lo mismo que suma la CLI sola (36 MiB) a su propio reposo. Con la ventana oculta, la interfaz suelta su búfer de pintado (~8 MiB). Lo que no cumple (10 tareas, 100 copias) es memoria del motor y de glibc, no de Slint.
4. **Volcados**: ninguno durante las medidas. Al preparar el entorno, un primer `sway` sin pantalla abortó al arrancar (14:44:55) porque la ruta de su socket pasaba de 108 bytes; desde entonces medir.py pone el socket en el `XDG_RUNTIME_DIR` del usuario, comprueba la longitud antes de lanzar sway y lo cierra con `swaymsg exit`, esperando a que salga.

### Linux: tras el rediseño (2026-12-24)

Las medidas de arriba repetidas con la ventana del rediseño ([diseno/fase3-rediseno](diseno/fase3-rediseno.md), paquetes R1 a R7, `main` en `0822557`) y, para comparar en las mismas condiciones, con la de antes del rediseño (`6f413e5`, la de la tabla de arriba), las dos en release y una tras otra. **Cambia el entorno**: desde el paquete R8, `medir.py` no lanza un sway sin pantalla sino un **Xvfb** (1920×1080, sin gestor de ventanas, X11) con el bus de sesión mínimo y HOME y las carpetas XDG temporales, y se lanza con [`humo/local.sh medir`](../crates/copyza-app/humo/local.sh), que comprueba `coredumpctl` antes y después. Con X11 las cifras no son las de sway (la ventana en reposo ocupa 22 MiB y no 28, por ejemplo), así que la comparación que vale es la de las dos columnas de esta tabla, no con la de arriba. Ningún volcado en ninguna de las dos tandas. Carga de 1 min al empezar cada fase, por debajo de 3 (0,5-2,7).

```sh
cargo build --release -p copyza-app -p copyza-cli
flock ~/copyza-bench/.cerrojo crates/copyza-app/humo/local.sh medir --salida nuevo.json
# La de antes del rediseño, con sus ajustes de niveles (sin la fase «oculta»,
# que necesita COPYZA_MEDIR_OCULTAR_MS):
flock ~/copyza-bench/.cerrojo crates/copyza-app/humo/local.sh medir --app <worktree de 6f413e5>/target/release/copyza-app \
    --ajustes-viejos --fases arranque,reposo,copia,diez,cien,motor,respuesta --salida antes.json
```

Los JSON: [linux-2026-12-24-interfaz-antes.json](benchmarks/linux-2026-12-24-interfaz-antes.json) y [linux-2026-12-24-interfaz-rediseno.json](benchmarks/linux-2026-12-24-interfaz-rediseno.json). «Simple» equivale al nivel 1 de antes y «Con gráfica», al nivel 2; «Con gráfica y cola» no existía.

| Medida | Meta | Antes del rediseño | Con el rediseño | |
|---|---|---|---|---|
| Arranque en caliente (mediana de 10) | ≤ 200 ms | 54,7 ms (53-56) | **56,1 ms** (55-58) | = |
| Arranque en frío (mediana de 10) | ≤ 400 ms | 89,1 ms (86-104) | **93,2 ms** (64-95) | = |
| Memoria en reposo (PSS) | < 60 MB | 21,8 MiB | **23,7 MiB** | +1,9 MiB |
| CPU en reposo (proceso / interfaz) | 0,0 % | 0,2 / 0,0 % | **0,2 / 0,0 %** | = |
| Memoria con una copia, Simple / Con gráfica / Con gráfica y cola | < 70 MB | 57,2 / 57,4 / — MiB | **62,5 / 63,6 / 63,9 MiB** | +5-6 MiB |
| La misma copia con la CLI (memoria del motor) | — | 36,4 MiB | 38,3 MiB | +1,9 MiB |
| CPU de la interfaz copiando, Simple | ≤ 2 % | 2,19 % | **2,49-2,59 %** | +0,3-0,4 |
| CPU de la interfaz copiando, Con gráfica | ≤ 4 % | 2,89 % (sin movimiento, 2,79) | **3,78-3,98 %** (sin movimiento, 3,78) | +0,9-1,1 |
| CPU de la interfaz copiando, Con gráfica y cola | ≤ 4 % | — | **4,18-4,28 %** | nueva, ✗ por poco |
| CPU del proceso copiando (Simple / gráfica / cola) | — | 6,4 / 7,3 / — % | 6,8 / 7,7 / 8,6 % | |
| CPU con la ventana oculta en la bandeja | ≤ 0,3 % | — | **0,1 %** (proceso 4,7 %) | ✓ |
| CPU del puente | — | 0,0 % | 0,0 % | = |
| 10 tareas a la vez: memoria / CPU de la interfaz | < 80 MB | 270 MiB / 11,0 % | **291 MiB / 4,5 %** | memoria +20 MiB (motor); CPU −6,5 |
| 100 copias: crece el reposo (tarjetas abiertas / cerradas) | ≤ 5 MB | +93,7 / +52,4 MiB | **+83,7 / +52,0 MiB** | = |
| Fotograma más largo durante la copia | ≤ 100 ms | 5,2 ms | **28-31 ms** (p99 3,6-5,4 ms) | ✓, más caro |
| Latencia entrega → fotograma, p50 / p99 (Con gráfica) | p99 ≤ 20 ms | 2,5 / 17,0 ms | **3,9-4,0 / 16,1-32,5 ms** | p99 ✗ en una de dos tandas |
| Latencia, p99 Simple / Con gráfica y cola | p99 ≤ 20 ms | 17,1 / — ms | **29,3 / 32,0-33,3 ms** | ✗, ver abajo |
| Intervalo entre fotogramas con cambios, p99 | ≤ 120 ms | 102,9-111,5 ms | **108,0-111,5 ms** con gráfica; 300 ms en Simple | = con gráfica; Simple, ver abajo |
| Pausar: se ve / se pinta (mediana) | ≤ 100 ms | 2,0 / 3,8 ms | **4,2 / 7,3 ms** | ✓ |
| Cancelar: se ve / termina (mediana) | ≤ 100 ms / ≤ 1 s | 17,1 / 17,2 ms | **3,3 / 18,9 ms** | ✓ |
| Binario release sin símbolos | ≤ 20 MiB | 27,6 MiB (28 915 936 bytes) | **31,5 MiB** (33 000 528 bytes) | +3,9 MiB |

**Qué empeora y por qué.**

1. **CPU con la gráfica (+0,9-1,1 puntos, 3,8-4,0 %) y con la cola (4,2-4,3 %; la meta es 4 %)**. Los fotogramas son igual de frecuentes que antes (2,1-2,3 por entrega del puente, a 10 Hz, como ya pasaba: ver «CPU de la interfaz» arriba) pero cuestan más: p99 de 4,0-4,3 ms con la gráfica y 4,9-5,4 ms con la cola, frente a 1,7 ms. Con el renderizador por software se repinta la zona que cambia. Lo más probable, sin perfilarlo aún, es que el coste venga de que ahora en cada entrega cambian a la vez la velocidad total de la barra de pestañas, la barra total, las dos barras finas, la gráfica con sus ejes, sus etiquetas, las capacidades y la franja, la fila de casillas del cuello y, con la cola abierta, la fila del fichero en curso: son zonas repartidas por toda la ventana y el repintado se acerca a la ventana entera. Es lo que piden los bocetos (§1 de fase3-rediseno). **Siguiente paso**, el mismo que dejó L: averiguar por qué cada entrega pinta dos veces: con un fotograma por entrega se ahorraría buena parte de esta CPU.
2. **Fotograma más largo, 28-31 ms**: unos pocos por sesión (el p99 se queda en 3,6-5,4 ms) en todos los modos, también con la ventana que luego se oculta; antes, 5 ms. Lejos de la meta de 100 ms.
3. **Memoria con una copia, +5-6 MiB**: 1,9 MiB del motor (la misma copia con la CLI: la cola viva de R1, con su instantánea de la cola y las capacidades), 1,9 MiB de la ventana en reposo (pestañas, Registro y Ajustes) y 1-2 MiB de la gráfica con ejes y de la cola. Con 10 tareas, +20 MiB del motor por la misma causa; la CPU de la interfaz con 10 tareas baja de 11,0 % a 4,5 % porque ya no hay diez tarjetas pintándose: solo se pinta la copia elegida.
4. **Latencia p99, 16-33 ms** (antes, 17 ms): la mediana sigue en 4 ms, y en dos tandas «Con gráfica» dio 16 y 32 ms. Lo más probable es que algunas entregas lleguen con el segundo fotograma de la anterior en marcha y esperen uno o dos fotogramas más, ahora más caros (punto 1). No se ha comprobado. **Siguiente paso**: el del punto 1.
5. **Binario, +3,9 MiB**: las tres pestañas, la cola virtual y la gráfica con ejes (el código que genera Slint). Ya no cumplía (ver arriba).

**Latencia en «Simple».** La primera tanda dio p99 de 204 ms, pero no era la interfaz sino la medida. Con la copia frenada a 5 MB/s, el motor avanza a saltos de bloque: en 36 de cada 66 progresos no ha copiado nada nuevo, tanto el de antes como el de ahora (comprobado con `copyza cp --limite 5000000 --json`).
- **Qué pasaba**: la vista de «Simple» no cambia y Slint no pinta, así que `medir.rs` esperaba al siguiente cambio y lo apuntaba como latencia de la entrega vieja. En una sesión, de 121 entregas solo 83 llegaron a pintarse. La ventana de antes pintaba siempre porque su tarjeta enseñaba cifras que cambiaban en cada entrega.
- **Corregido en R8**: si llega otra entrega antes de que empiece el fotograma, cuenta la nueva (`medir.rs`, «Fluidez»). Un hilo de la interfaz parado sigue contando, porque la entrega se apunta al llamar a `upgrade_in_event_loop`.
- **Con la corrección**, «Simple» da un p99 de 29,3 ms (la segunda tanda, solo de la fase de copia, en `copia_segunda_tanda` del JSON). En los modos con gráfica nada cambia, porque cada entrega pinta: la gráfica avanza siempre.
- **El intervalo p99 de 300 ms en «Simple»** sale de lo mismo: pasan hasta 300 ms sin nada nuevo que pintar, y no es la interfaz parada (el fotograma más largo es de 28 ms).

### Linux: pendientes de la Fase 3 (2026-12-25)

Las metas que quedaron fuera al cerrar el rediseño, repetidas con la rama `pendientes-f3` en las mismas condiciones que la tabla de arriba (Xvfb, release, `humo/local.sh medir`). Qué se cambió y por qué: [diseno/fase3-rediseno §6](diseno/fase3-rediseno.md#6-metas-de-la-interfaz-en-linux-pendientes-de-la-fase-3-2026-12-25). La columna «Antes» es la de «Con el rediseño» de arriba, más una tanda de la fase de copia con el binario de `main` (`cd27b50`) la misma noche. Ningún volcado. JSON: [linux-2026-12-25-interfaz-pendientes.json](benchmarks/linux-2026-12-25-interfaz-pendientes.json).

```sh
cargo build --release -p copyza-app -p copyza-cli -p copyza-bench
flock ~/copyza-bench/.cerrojo crates/copyza-app/humo/local.sh medir --salida nuevo.json
# La velocidad, con rutas absolutas (local.sh cambia HOME):
flock ~/copyza-bench/.cerrojo crates/copyza-app/humo/local.sh medir --fases velocidad --conjuntos grandes \
    --repeticiones-velocidad 3 --corpus ~/copyza-bench/corpus --destino ~/copyza-bench/destino-gui
cargo build --profile distribucion -p copyza-app   # el binario con LTO completo
```

| Medida | Meta | Antes | Ahora | |
|---|---|---|---|---|
| Fotogramas por entrega del puente, Simple / Con gráfica / Con gráfica y cola | 1 | 1,57 / 2,33 / 2,30 | **0,86 / 1,27 / 1,27** | el segundo fotograma, quitado |
| CPU de la interfaz copiando, Simple | ≤ 2 % | 2,49-2,59 % | **2,39-2,49 %** | ✗, ver abajo |
| CPU de la interfaz copiando, Con gráfica (sin movimiento) | ≤ 4 % | 3,78-3,98 % (3,78-3,88) | **3,68-3,78 %** (3,48-3,68) | ✓ |
| CPU de la interfaz copiando, Con gráfica y cola | ≤ 4 % | 4,18-4,28 % | **3,98-4,08 %** | en el límite |
| CPU del proceso copiando (Simple / gráfica / cola) | — | 6,8 / 7,7-8,2 / 8,6 % | 7,0 / 8,0 / 8,4-8,6 % | = |
| Memoria con una copia, Simple / Con gráfica / Con gráfica y cola | < 70 MB | 62,5 / 63,6 / 63,9 MiB | **60,9 / 61,6 / 61,8 MiB** | −2 MiB |
| 100 copias: crece el reposo, tarjetas abiertas | ≤ 5 MB | +83,7 MiB | **+6,9-8,3 MiB** (tres tandas) | casi |
| 100 copias: crece el reposo, tarjetas cerradas | ≤ 5 MB | +52,0 MiB | **+3,2-4,0 MiB** (tres tandas) | ✓ |
| 10 tareas a la vez: memoria / CPU de la interfaz | < 80 MB | 291 MiB / 4,5 % | **288 MiB / 3,1-3,3 %** | ✗, es el motor |
| `grandes`, la GUI frente a la CLI (duración según el motor, mediana de 3) | ≥ 99 % | — | **301 / 304 ms (101 %)** | ✓ |
| Latencia entrega → fotograma, p50 / p99 | p99 ≤ 20 ms | 3,5-4,2 / 29-33 ms | **3,8-4,5 / 32-36 ms** | ✗, ver abajo |
| Fotograma más largo / p99 | ≤ 100 ms | 28-31 / 3,5-5,6 ms | 30-33 / 4,1-5,6 ms | = |
| Arranque en caliente / en frío | ≤ 200 / 400 ms | 56,1 / 93,2 ms | 57,7 / 94,3 ms | = |
| Memoria y CPU en reposo | < 60 MB, 0 % | 23,7 MiB, 0,0 % | 23,3 MiB, 0,0 % | = |
| CPU con la ventana oculta | ≤ 0,3 % | 0,1 % | 0,1 % | = |
| Pausar se ve / Cancelar se ve / Cancelar termina (medianas) | ≤ 100 ms / 1 s | 4,2 / 3,3 / 18,9 ms | 4,5 / 3,1 / 17,8 ms | = |
| Binario release, sin símbolos | ≤ 20 MiB | 31,5 MiB (33 000 528 bytes) | **29,1 MiB** (30 520 016) | ✗ |
| Binario con el perfil `distribucion` (`lto = "fat"`) | ≤ 20 MiB | — | **25,6 MiB** (26 842 248, antes de rebasar sobre la Fase 4) | ✗, ver abajo |

Los fotogramas por entrega salen de `fotogramas_por_entrega`, nuevo en el resumen de `medir.py`; la columna «Antes» se midió con la misma cuenta. La CPU en dos cifras es de dos tandas (la de `medir` y la de una sesión de 10 s midiendo solo el hilo de la interfaz, de usuario y de sistema por separado: el sistema es 0,1-0,2 puntos).

**Lo que no se alcanza, y por qué (medido).**

1. **CPU en «Simple», 2,4-2,5 %; con la cola, 3,98-4,08 %, en el límite de la meta según la tanda**: con un fotograma por entrega, lo que queda es el coste de cada fotograma, mediana 2,6 ms. Con `SLINT_SOFTWARE_RENDERER_PARLEY_DISABLED=1` la misma sesión da 1,7 % y 1,5 ms: la mayor parte es el maquetado del texto con parley. Ese modo cambia cómo se dibuja el texto, así que no se usa.
2. **Latencia p99, 32-36 ms**: la mediana es de 4 ms. El p99 son las dos o tres entregas que caen en los fotogramas más largos (28-33 ms, uno o dos por sesión).
3. **Memoria con 10 tareas, 288 MiB**: diez regiones de 17 MiB y cuatro de 8 MiB, los búferes de cada motor en marcha, más 224 hilos (20 MiB de pilas). Es el motor, no la ventana.
4. **Binario**: lo fijo (datos de ICU del segmentador de texto, zbus, el código que genera Slint, los decodificadores de imagen de Slint, `.eh_frame`) pasa de 20 MiB. Detalle en fase3-rediseno §6.
5. **100 copias con las tarjetas abiertas, +6,9-8,3 MiB**: unos 70 KiB por tarjeta abierta; con las tarjetas cerradas, +3,2-4,0 MiB.

## Copia por red (Fase 5, primera mitad)

### Linux: portátil de desarrollo, agente local por tuberías (2026-12-25)

`copyza cp ORIGEN x:DESTINO --agente-local` lanza `copyza agent --servir` como proceso hijo y le habla por sus tuberías: es exactamente el camino de `ssh equipo copyza agent --servir`, sin ssh ni red. Mide el coste del protocolo, del empaquetado, de la compresión y de la recepción (temporal, sincronización, verificación sin caché, renombrado, diario de la transferencia), no el de una red de verdad. Destino en el mismo Btrfs que el corpus, caché de lectura caliente (se lee el corpus antes de cada conjunto) y destino vacío salvo en «otra vez». Binario release de la rama `fase5a`. Carga de 1 min entre 4,5 y 5 en todas las medidas por otro agente compilando a la vez: las cifras son orientativas, y las de las columnas se tomaron en las mismas condiciones. Guion: [`medir_red.sh`, abajo](#guion-de-la-medida).

| Conjunto | copyza cp local (clonando) | copyza cp local (`--estrategia flujo`) | rsync -a local | Agente, sin compresión | Agente, zstd automático | Agente, otra vez (ya está todo) |
|---|---|---|---|---|---|---|
| `pequenos` (100 000 ficheros, 475 MB) | 9,4 s | 12,9 s | 14,3 s | **10,8 s** (9 300 ficheros/s) | 20,2 s (307 MB por el tubo) | **5,2 s**: ningún dato enviado |
| `codigo` (35 000 ficheros, 344 MB) | 3,3 s | 7,4 s | 5,2 s | 6,3 s | **5,0 s** (126 MB por el tubo, 2,7×) | **2,0 s** |
| `registros.log` + `pelicula.mkv` (2 GiB) | — | 3,1 s | 3,4 s | **14,5 s** (148 MB/s)¹ | 17,7 s (1,4 GB por el tubo) | — |

¹ Con el guardado de lo recibido de los ficheros a medias (cada 32 MiB) en un hilo aparte; antes de ese cambio, 17,5 s (123 MB/s). El resto de la tabla es de antes de ese cambio, que no afecta a los ficheros pequeños.

Qué dicen:

- **Ficheros pequeños**: por el agente va tan rápido como el motor local escribiendo de verdad (`flujo`: 12,9 s) y más que rsync en local (14,3 s), con las mismas garantías (temporal, sincronización agrupada con `syncfs`, relectura sin caché y BLAKE3, renombrado, diario). La primera versión daba 30 s (3 300 ficheros/s); lo que la dejó en 10,8 s: grupos de 4 096 ficheros y 250 ms en el hilo del diario cuando hay `syncfs` (como en la copia local, §3.1 de fase2), un `syncfs` por grupo en lugar de un `fsync` por carpeta, no consultar el diario de la transferencia fichero a fichero cuando está vacío, y escribir en stdout sin el `LineWriter` de Rust (buscaba saltos de línea en cada trozo binario).
- **zstd en el tubo local cuesta**: con `pequenos` (texto y binarios mezclados) baja los bytes un 35 % y duplica el tiempo, porque aquí el tubo es casi gratis; en una red de 100 Mb/s esos 168 MB de menos son 13 s ahorrados. Con `codigo` (texto) ya gana incluso en local. Con la película (`.mkv`), la lista de extensiones la salta; el `.log` sí se comprime, y por eso los 1,4 GB.
- **Ficheros grandes, 148 MB/s**: es el techo de esta primera mitad en local. Un único hilo recibe, escribe y calcula el BLAKE3; después, el finalizador relee sin caché para verificar. En una red de 1 Gb/s (≈ 118 MB/s útiles) no limita; en 10 Gb/s sí: el multiflujo de la segunda mitad (§11 de [fase5](diseno/fase5.md)) reparte los trozos grandes entre varios hilos.
- **Otra vez**: 5,2 s para 100 000 ficheros sin enviar un byte de datos. El destino calcula el BLAKE3 de lo que ya tiene si el tamaño coincide; el origen siempre calcula el suyo para el manifiesto. Es más lento que rsync con su comparación por fecha y tamaño, pero rsync no comprueba el contenido.

**Por ssh a localhost: no medido.** En este portátil `ssh -o BatchMode=yes localhost true` pide contraseña (no hay clave autorizada para localhost) y no se toca la configuración ssh del usuario. El camino es el mismo que el del agente local; lo que añadiría ssh es el coste de su cifrado y, entre equipos, la latencia de la red.

**Objetivo ≥ 10× frente a SMB con ficheros pequeños: no medible aquí.** Haría falta un servidor SMB en otro equipo de la LAN. El planteamiento del protocolo (un solo flujo con ficheros empaquetados, sin una ida y vuelta por fichero) es lo que debe darlo; queda para la medida con dos equipos reales.

#### Guion de la medida

```sh
B=target/release/copyza; C=~/copyza-bench/corpus; D=~/copyza-bench/tmp-f5a
# XDG_STATE_HOME temporal: el diario de la transferencia no va a la carpeta real.
export XDG_STATE_HOME=$(mktemp -d)
for conj in pequenos codigo; do
  find $C/$conj -type f -print0 | xargs -0 cat > /dev/null           # caché caliente
  rm -rf $D; mkdir -p $D; time $B cp --diarios $XDG_STATE_HOME/d $C/$conj $D/
  rm -rf $D; mkdir -p $D; time $B cp --estrategia flujo --diarios $XDG_STATE_HOME/d $C/$conj $D/
  rm -rf $D; mkdir -p $D; time rsync -a $C/$conj $D/
  rm -rf $D; mkdir -p $D; time $B cp --agente-local --compresion no $C/$conj x:$D/
  rm -rf $D; mkdir -p $D; time $B cp --agente-local $C/$conj x:$D/
  time $B cp --agente-local $C/$conj x:$D/                             # otra vez
done
# Grandes: lo mismo con $C/grandes/registros.log $C/grandes/pelicula.mkv
```

## Copia por red (Fase 5, segunda mitad)

### Linux: portátil de desarrollo, dos «equipos» por QUIC en el bucle local (2026-12-25)

Dos equipos en el mismo portátil, cada uno con su HOME y su `XDG_CONFIG_HOME` temporales y emparejados (huellas fijadas en `equipos.json`): `copyza agent --escuchar 0 --direccion 127.0.0.1 --carpeta …` en uno y `copyza cp --compresion no --flujos N ORIGEN copyza://a@127.0.0.1:PUERTO/` en el otro. Sin mDNS (`COPYZA_SIN_MDNS=1`), sin puertos fuera de 127.0.0.1. Mide QUIC (TLS 1.3, ring) más el protocolo y la recepción completa (temporal, `syncfs`, relectura sin caché y BLAKE3, renombrado, diario), no una red de verdad. Corpus con la caché caliente, destino vacío en el mismo Btrfs. Binario release de la rama `fase5b`. Carga de 1 min entre 3 y 5,7 por otros agentes: los grandes se repitieron tres veces y varían mucho (el disco manda); se da la mediana y el intervalo. «Tuberías» es la misma copia por `--agente-local` (la de la primera mitad), medida a la vez.

| Conjunto | QUIC, 1 flujo de datos | QUIC, 4 flujos | QUIC, 8 flujos | QUIC, 4 flujos y zstd | Tuberías (1 flujo) |
|---|---|---|---|---|---|
| `pequenos` (100 000 ficheros, 475 MB) | 13,5 s | **11,1 s** (9 000 ficheros/s) | 11,8 s | 19,5 s (307 MB por la red) | 14,0 s |
| `codigo` (35 000 ficheros, 344 MB) | 5,1 s | **4,9 s** | 5,0 s | 4,9 s (126 MB por la red) | 6,5 s |
| `registros.log` + `pelicula.mkv` (2 GiB) | 10,1 s, 214 MB/s (9,0-15,3) | **9,6 s, 225 MB/s** (9,5-14,9) | 10,0 s (una vez) | 9,8 s (1,4 GB por la red) | 12,8 s (10,3-22,9) |

Qué dicen:

- **El techo de 148 MB/s de la primera mitad se pasa**: con QUIC los datos van por flujos propios, con un hilo de recepción por flujo y otro para el control, así que incluso con un flujo de datos recibir, escribir y hashear ya no comparten hilo con el manifiesto y las confirmaciones. Con los dos ficheros grandes, 214-240 MB/s; lo que limita ahora es el disco (escribir 2 GiB, sincronizar y releer sin caché en el mismo Btrfs que se lee): 4 flujos no dan más porque solo hay dos ficheros (cada fichero va entero por un flujo, fase5 §11) y el disco ya está lleno.
- **Ficheros pequeños**: 4 flujos reparten los paquetes y bajan de 13,5 a 11,1 s; 8 no mejoran (el receptor ya agrupa con `syncfs` y el cuello es el sistema de ficheros). QUIC con cifrado va igual o mejor que las tuberías sin cifrar.
- **zstd** sigue sin compensar en local con `pequenos` (el bucle local es gratis) y empata con `codigo` mandando 2,7× menos: en una wifi es donde gana.
- **Cifrado**: TLS 1.3 con AES-GCM de ring no se nota a estas velocidades (el reactor de QUIC es un hilo y no llegó a ser el cuello).

**Entre dos equipos de verdad: no medido aquí** (no hay un segundo equipo ni se usa la red de casa). El protocolo de la medida es el caso 10 de [protocolo.md](benchmarks/protocolo.md#10-equipos-emparejados-fase-5-pruebas-a-mano).

#### Guion de la medida (QUIC)

```sh
B=target/release/copyza; C=~/copyza-bench/corpus
T=$(mktemp -d -p ~/copyza-bench tmp-f5b.XXXX); D=$T/compartida; mkdir -p $D
export COPYZA_SIN_MDNS=1
en() { local n=$1; shift; HOME=$T/$n XDG_CONFIG_HOME=$T/$n/config XDG_STATE_HOME=$T/$n/estado "$@"; }
# Dos equipos emparejados a mano: cada uno crea su identidad (copyza agent la crea al
# arrancar; aquí, con un emparejamiento por 127.0.0.1) y fija la huella del otro.
en a $B equipos emparejar --esperar --direccion 127.0.0.1 --puerto 47018 &   # confirmar con «s»
en b $B equipos emparejar 127.0.0.1:47018                                    # ídem
en a $B agent --escuchar 47017 --direccion 127.0.0.1 --carpeta $D &
for f in 1 4 8; do
  rm -rf $D/*; time en b $B cp --compresion no --flujos $f $C/pequenos copyza://a@127.0.0.1:47017/
done
rm -rf $D/*; time en b $B cp --flujos 4 $C/pequenos copyza://a@127.0.0.1:47017/   # con zstd
# Lo mismo con codigo y con grandes/registros.log grandes/pelicula.mkv. Al acabar: kill %2; rm -rf $T
```

## Optimizador (Fase 6)

### Linux: portátil de desarrollo (2026-12-25)

Binario release de la rama `fase6`, `copyza cp --estrategia flujo` (lectura única con hash, sin clonar: el camino donde mandan las palancas), destino vacío en el mismo Btrfs del NVMe QLC (o en tmpfs), corpus con la caché caliente, HOME temporal, en serie y alternando con y sin `--sin-optimizar`. Lo que decidió el bucle sale de `--decisiones`. Diseño en [diseno/fase6](diseno/fase6.md).

| Copia | Con optimizar | `--sin-optimizar` | Lo que decidió el bucle |
|---|---|---|---|
| `pequenos` (100 000 ficheros) | 14,6 / 12,2 s | 12,1 / 14,6 s | Probó 8 → 4 hilos (`por_fichero`): +12,6 %, no pasa el ruido, vuelta atrás |
| `codigo` (35 000) | 7,3 / 7,7 s | 7,7 / 6,8 s | 8 → 4 hilos: −59 %, vuelta atrás |
| `pequenos` + `codigo` (135 000, 820 MB) | 18,9 / 20,9 s | 18,1 / 18,3 s | 8 → 4 hilos: −25 %, vuelta atrás (la primera prueba, a los 13-17 s: antes el cuello era el escaneo) |
| Lo mismo, con el corte de pruebas (§5.5) | 18,8 / 19,5 s | 19,0 / 18,2 s | 8 → 4 hilos: −34 %, vuelta atrás |
| `pelicula.mkv` (1 GiB) | 1,9 / 9,4 s | 7,2 / 8,2 s | 8 → 4 hilos (`disco_destino`): −19 %, vuelta atrás |
| `grandes` (4 GiB) | 14,1 s | 27,5 s | 8 → 4 hilos: −62 %, vuelta atrás; bloque 1 → 2 MiB, en prueba al terminar |
| `pequenos` + `codigo` a tmpfs | 4,2 / 2,5 s | 3,6 / 2,4 s | Nada: acaba antes de la primera medida |
| `imagen-disco.img` (2 GiB) a tmpfs | 2,9 / 2,3 s | 2,3 / 2,3 s | Nada |
| `pequenos` por QUIC en el bucle local, 4 flujos y zstd | 13,6 / 11,5 s | 18,4 / 11,2 s | Nada: ninguna cola del emisor llena (manda el receptor), no se prueba nada |

Qué dicen:

- **En este equipo los perfiles ya aciertan, y el bucle lo confirma sin estropear nada**: cada palanca que probó empeoraba, volvió atrás en la misma medida, y ninguna copia acabó con un valor peor que el perfil (salvo la prueba en curso al terminar). Las diferencias entre con y sin optimizar están dentro del ruido del SSD QLC, que llega a 2-4× entre copias iguales (`pelicula.mkv`, `grandes`): con dos repeticiones no se puede afirmar ni una mejora ni un empeoramiento.
- **Lo que cuesta optimizar es la prueba que falla**: 2,75 s (750 ms para asentarse y 2 s de medida) con la mitad de hilos, a −19 a −62 %. En una copia de 20 s es un 3-8 %. De ahí el corte de las pruebas que van claramente peor (§5.5 del diseño); con el ruido de este disco no siempre salta (−34 % con mucho ruido no pasa el criterio de dos errores típicos).
- **Las copias cortas acaban con el perfil**, que es lo que pedía la fase: a tmpfs ninguna dura lo bastante para medir.
- **Que cada palanca mejore o se desactive sola** se comprueba con plantas simuladas en `copyza-opt` (un disco que se atasca con más hilos baja a 1 hilo; un bloque con óptimo en 4 MiB se asienta en 4 MiB; sin efecto, ninguna se queda cambiada ni con ±20 % de ruido; con poca diferencia, se desactiva tras dos pruebas) y en el motor de verdad con un disco simulado (`crates/copyza-core/tests/optimizador.rs`: de 8 a 2 hilos, +41 % y +26 %). Donde los perfiles no aciertan (HDD, USB, un NAS) es donde el bucle tiene que ganar: caso O1 del [protocolo](benchmarks/protocolo.md#11-optimizador-fase-6-pruebas-a-mano).

**Memoria con diez copias** (`copyza-bench memoria`, diez copias frenadas a 2,5 MB/s de 20 ficheros de 4 MiB en un proceso, como la fase «diez» de `medir.py` sin la ventana):

| | RSS | PSS | Hilos |
|---|---:|---:|---:|
| Una copia | 17,5 MB | 14,7 MB | 23 |
| Diez, antes (ya con el reparto de hilos) | 233 MB | 230 MB | 145 (224 sin el reparto, medido en la Fase 3) |
| Diez, mensajes de los canales en `Box` | 71-98 MB | 68-95 MB | 145 |
| Diez, y presupuesto de búferes de 32 MiB | **61-64 MB** | **59-61 MB** | 145 |

Las diez regiones de 17 MiB que se veían en la Fase 3 no eran búferes de datos sino los huecos que reservan al crearse los canales acotados del motor (§10 del diseño). Con la ventana (23 MiB en reposo) debería quedar cerca de la meta de 80 MB; la medida con la ventana de verdad es el caso O4 del protocolo.

**Temporal sin nombre** (`O_TMPFILE` y `linkat`) y **diccionarios de zstd**: medidos y descartados, con las tablas en §11 y §12 del [diseño](diseno/fase6.md).
