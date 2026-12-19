# Spike de E/S: compio frente a backends propios

Investigación y medidas del 2026-12-19. Código en [spikes/io](../../spikes/io/) y datos crudos en `spikes/io/resultados/`.

## Resumen

- **En el disco de desarrollo (LUKS + Btrfs con zstd:1), copiando ficheros pequeños, todos los backends paralelos empatan en unos 8 000 ficheros/s**: pool de hilos, compio e io_uring propio quedan entre 7 800 y 8 200, con rangos que se solapan. El síncrono hace 5 300. El límite no es la API de E/S, es Btrfs creando y escribiendo ficheros: crear 100 000 ficheros **vacíos** ya topa en unos 25 000/s y no escala con hilos.
- **La meta de ≥ 30 000 ficheros/s en `pequenos` copiando datos no se puede alcanzar en este sistema de ficheros con ninguna API.** Copyza sí supera a las herramientas que copian datos: 8 200 frente a los 5 600 de rsync (1,45×) y los 3 700 de `cp --reflink=never` (2,2×). Clonando llega a 22 000/s, igual que fcp.
- **Donde el sistema de ficheros no limita (tmpfs → tmpfs), el pool de hilos es el más rápido**: 87 000 ficheros/s frente a 79 000 del io_uring propio (con los hilos io-wq limitados) y 69 000 de compio. io_uring no acelera los ficheros pequeños porque el núcleo resuelve `openat(O_CREAT)` en sus propios hilos io-wq: es un pool de hilos con más intermediarios.
- **La lectura sí escala con paralelismo**: leer `pequenos` en frío sube de 7 600 a 49 000 ficheros/s con 32 hilos, 4-8 anillos io_uring o compio (destino tmpfs). Los tres empatan con suficiente profundidad.
- **BLAKE3 en la misma lectura sale casi gratis**: menos del 3 % con ficheros pequeños en paralelo y del 0 al 10 % en el resto, siempre dentro del ruido del disco.
- **Recomendación**: motor con un **pool de hilos portable y llamadas bloqueantes** (std/rustix) detrás de un trait de backend por lotes. **No adoptar compio** como base del motor. Dejar io_uring (Linux) e IoRing (Windows 11) como backends opcionales de la Fase 2, que solo entran si ganan con medidas en ext4, XFS o NTFS.

## Método

### Backends

Los cinco backends tienen la misma semántica: escanear el origen (con `stat` para saber el tamaño), crear las carpetas, copiar cada fichero leyendo hasta el tamaño conocido, escribir, cerrar y llamar a `sync()` al final. Ninguno usa `copy_file_range` ni FICLONE, que en Btrfs clonan. Con `--hash`, cada backend calcula BLAKE3 con el mismo buffer que acaba de leer (lectura única).

| Backend | Implementación |
|---|---|
| `sync` | Un hilo, `std::fs`, buffer de 1 MiB |
| `pool` | N hilos con llamadas bloqueantes que se reparten la lista de ficheros en lotes de 16. Con `--direct`, O_DIRECT y buffers alineados a 4 KiB en ficheros ≥ 1 MiB |
| `compio` | compio **0.19.2** (última estable; la 0.20 está en beta), modelo thread-per-core: N runtimes, uno por hilo, cada uno con `qd` tareas `async` que abren, leen con `read_at`, escriben con `write_all_at` y cierran con `close().await`. Todo va por io_uring |
| `uring` | Crate `io-uring` **0.7.17**. Un anillo por hilo, `qd` ficheros en vuelo por anillo y descriptores directos (fixed files). Ficheros ≤ 256 KiB: **una cadena enlazada de seis SQE** (`openat → read → close → openat → write → close`) enviada de una vez. Ficheros grandes: máquina de estados con dos buffers de 1 MiB (lee el trozo i+1 mientras escribe el i). Anillo con `SINGLE_ISSUER + DEFER_TASKRUN`. `--iowq K` limita los hilos io-wq |
| `clone` | `ioctl(FICLONE)` con el pool de 8 hilos, solo para tener la cifra del clonado |

### Medida

- Máquina: la de la [línea base](../benchmarks.md#línea-base-fase-0) (NVMe Crucial P3 QLC al 80 %, LUKS + Btrfs `compress=zstd:1`, 16 hilos, 27 GB de RAM, núcleo 7.3.6, sin TRIM).
- Antes de cada copia: se borra el destino, `sync` y `posix_fadvise(DONTNEED)` en cada fichero del origen (sin sudo, así que los metadatos siguen en caché). El tiempo va del escaneo al final del `sync()`, como en copyza-bench.
- Tras cada copia se comprueban entradas, carpetas y tamaños. La primera repetición de cada backend y conjunto con `--hash` compara además el contenido de origen y destino con BLAKE3, y la huella calculada por el backend durante la copia se compara con la del origen. **Las 201 copias pasaron la verificación** y todas las huellas coincidieron.
- 3 repeticiones y mediana. CPU: tiempo de usuario y de sistema del proceso con `getrusage`, que incluye los hilos io-wq del anillo pero no los kworkers de Btrfs (compresión y cifrado), más la ocupación de todo el sistema según `/proc/stat`.
- Tres escenarios: **Btrfs → Btrfs** (el caso real), **Btrfs en frío → tmpfs** (aísla la lectura) y **tmpfs → tmpfs** (aísla el coste de la API por fichero, sin disco ni Btrfs).
- **Ruido**: se esperó a que la carga bajase de 2 (tardó 4,5 minutos) y la tanda empezó con carga 1,8. A los pocos minutos el otro agente volvió a compilar y la carga de 1 minuto pasó de 5 a 40-90 durante la tanda de Btrfs; parte de esa carga son los propios hilos del spike esperando E/S. Las cifras de ficheros pequeños tienen rangos estrechos (±2 %). Las de datos grandes (`grandes`, `mezcla`) varían hasta 3× entre repeticiones por la caché SLC del disco QLC, como ya pasó en la línea base: no sirven para ordenar backends.

## Resultados

### Btrfs → Btrfs (caso real)

`h` = hilos o anillos; `qd` = ficheros en vuelo por hilo. «usr+sys» es el tiempo de CPU del proceso en la repetición mediana.

| Conjunto | Configuración | Mediana (s) | Rango (s) | Ficheros/s | MB/s | usr+sys (s) | CPU del sistema | Verificación |
|---|---|---:|---:|---:|---:|---:|---:|---|
| pequenos | `sync` | 18,78 | 18,69–18,98 | 5 325 | 25 | 0,6+9,8 | 13 % | sí |
| pequenos | `sync --hash` | 19,59 | 19,34–28,14 | 5 106 | 24 | 1,2+9,9 | 12 % | BLAKE3 |
| pequenos | `pool h=4` | 12,82 | 12,77–12,92 | 7 800 | 37 | 0,7+12,3 | 19 % | sí |
| pequenos | `pool h=8` | 12,59 | 12,47–12,65 | 7 941 | 38 | 0,8+14,9 | 20 % | sí |
| pequenos | `pool h=8 --hash` | 12,70 | 12,57–14,47 | 7 872 | 37 | 1,4+15,3 | 22 % | BLAKE3 |
| pequenos | `pool h=16` | 12,63 | 12,40–12,91 | 7 920 | 38 | 0,8+15,9 | 22 % | sí |
| pequenos | `pool h=32` | 12,19 | 12,05–12,20 | **8 200** | 39 | 0,8+17,0 | 22 % | sí |
| pequenos | `compio h=1 qd=64` | 12,32 | 12,29–12,53 | 8 115 | 39 | 0,9+18,3 | 22 % | sí |
| pequenos | `compio h=4 qd=16` | 12,58 | 12,43–12,72 | 7 951 | 38 | 1,5+23,7 | 26 % | sí |
| pequenos | `compio h=4 qd=16 --hash` | 12,56 | 12,51–12,75 | 7 963 | 38 | 2,1+25,0 | 27 % | BLAKE3 |
| pequenos | `compio h=8 qd=16` | 12,57 | 12,54–12,62 | 7 953 | 38 | 1,7+26,4 | 27 % | sí |
| pequenos | `uring h=1 qd=64` | 12,54 | 12,28–12,58 | 7 974 | 38 | 0,5+22,3 | 24 % | sí |
| pequenos | `uring h=4 qd=32` | 12,73 | 12,53–12,91 | 7 856 | 37 | 0,8+23,3 | 25 % | sí |
| pequenos | `uring h=4 qd=32 --hash` | 12,65 | 12,46–12,71 | 7 902 | 38 | 1,4+23,0 | 26 % | BLAKE3 |
| pequenos | `uring h=4 qd=32 iowq=2` | 12,65 | 12,58–12,75 | 7 906 | 38 | 0,7+17,5 | 22 % | sí |
| pequenos | `uring h=8 qd=32` | 12,64 | 12,41–12,68 | 7 913 | 38 | 0,9+23,2 | 26 % | sí |
| pequenos | `clone h=8` (FICLONE) | 4,53 | 4,51–4,60 | 22 071 | — | 0,6+15,2 | 31 % | sí |
| codigo | `sync` | 7,91 | 7,74–8,58 | 4 424 | 43 | 0,3+3,9 | 16 % | sí |
| codigo | `sync --hash` | 10,01 | 8,40–15,71 | 3 496 | 34 | 0,5+4,0 | 13 % | BLAKE3 |
| codigo | `pool h=8` | 5,87 | 5,13–6,32 | **5 958** | 59 | 0,3+5,3 | 26 % | sí |
| codigo | `pool h=8 --hash` | 6,12 | 5,94–6,49 | 5 719 | 56 | 0,6+5,7 | 32 % | BLAKE3 |
| codigo | `pool h=16` | 6,25 | 5,96–6,44 | 5 604 | 55 | 0,4+6,8 | 34 % | sí |
| codigo | `compio h=4 qd=16` | 5,98 | 5,66–6,00 | 5 855 | 58 | 0,5+7,7 | 22 % | sí |
| codigo | `compio h=4 qd=16 --hash` | 6,00 | 5,76–6,23 | 5 834 | 57 | 0,9+7,5 | 22 % | BLAKE3 |
| codigo | `uring h=1 qd=64` | 6,32 | 6,17–6,41 | 5 540 | 54 | 0,2+8,5 | 21 % | sí |
| codigo | `uring h=4 qd=32` | 6,08 | 6,03–6,17 | 5 757 | 57 | 0,3+8,2 | 22 % | sí |
| codigo | `uring h=4 qd=32 --hash` | 6,12 | 6,09–6,13 | 5 721 | 56 | 0,6+8,0 | 21 % | BLAKE3 |
| grandes | `sync` | 25,96 | 24,28–28,37 | 3 | 165 | 0,0+2,8 | 11 % | sí |
| grandes | `sync --hash` | 12,12 | 7,43–14,12 | 3 | 354 | 1,8+2,7 | 21 % | BLAKE3 |
| grandes | `pool h=4 --hash` | 7,57 | 5,00–15,11 | 3 | 567 | 1,9+2,6 | 31 % | BLAKE3 |
| grandes | `pool h=4 --hash --direct` | 17,87 | 14,10–28,72 | 3 | 240 | 1,5+2,8 | 8 % | BLAKE3 |
| grandes | `compio h=1 qd=4 --hash` | 24,84 | 19,20–31,75 | 3 | 173 | 2,8+4,6 | 11 % | BLAKE3 |
| grandes | `uring h=1 qd=4 --hash` | 10,99 | 8,62–19,79 | 3 | 391 | 2,3+5,2 | 23 % | BLAKE3 |
| mezcla | `sync --hash` | 16,41 | 12,70–16,62 | 609 | 410 | 3,0+5,4 | 17 % | BLAKE3 |
| mezcla | `pool h=8 --hash` | 34,17 | 18,78–49,48 | 293 | 197 | 3,1+7,7 | 10 % | BLAKE3 |
| mezcla | `compio h=4 qd=16 --hash` | 15,19 | 13,19–49,42 | 658 | 443 | 5,0+13,7 | 23 % | BLAKE3 |
| mezcla | `uring h=4 qd=32 --hash` | 35,38 | 19,62–42,32 | 283 | 190 | 5,1+13,6 | 13 % | BLAKE3 |

En `pequenos`, el escaneo cuesta 0,47 s y el `sync()` final unos 0,5 s; el resto es la copia.

### Btrfs en frío → tmpfs (solo cuesta la lectura)

| Configuración | Mediana (s) | Rango (s) | Ficheros/s | usr+sys (s) |
|---|---:|---:|---:|---:|
| `sync --hash` | 13,20 | 13,10–13,51 | 7 577 | 1,1+6,0 |
| `pool h=8 --hash` | 4,66 | 4,12–5,28 | 21 444 | 1,2+6,5 |
| `pool h=32 --hash` | 2,01 | 1,89–2,15 | **49 660** | 1,4+9,0 |
| `compio h=4 qd=16 --hash` | 2,18 | 2,05–2,36 | 45 768 | 1,3+8,9 |
| `compio h=8 qd=32 --hash` | 2,09 | 2,06–2,14 | 47 806 | 1,6+13,9 |
| `uring h=1 qd=64 --hash` | 4,66 | 4,62–4,74 | 21 442 | 0,8+10,2 |
| `uring h=4 qd=64 --hash` | 2,13 | 2,07–2,18 | 46 979 | 0,8+14,2 |
| `uring h=8 qd=64 --hash` | 2,05 | 2,04–2,16 | 48 738 | 1,0+16,3 |

### tmpfs → tmpfs (solo cuesta la API)

| Conjunto | Configuración | Mediana (s) | Ficheros/s | usr+sys (s) |
|---|---|---:|---:|---:|
| pequenos | `sync` | 3,07 | 32 617 | 0,5+2,5 |
| pequenos | `sync --hash` | 3,55 | 28 156 | 1,0+2,5 |
| pequenos | `pool h=4` | 1,24 | 80 810 | 0,6+2,9 |
| pequenos | `pool h=8` | 1,15 | **87 169** | 0,6+5,0 |
| pequenos | `pool h=8 --hash` | 1,18 | 84 908 | 1,1+4,9 |
| pequenos | `pool h=16` | 1,22 | 82 098 | 0,6+8,5 |
| pequenos | `compio h=1 qd=64` | 1,71 | 58 328 | 0,6+5,2 |
| pequenos | `compio h=4 qd=16` | 1,46 | 68 699 | 1,0+10,3 |
| pequenos | `compio h=4 qd=16 --hash` | 1,47 | 68 230 | 1,5+9,8 |
| pequenos | `compio h=8 qd=16` | 1,63 | 61 494 | 1,1+12,5 |
| pequenos | `uring h=1 qd=64` | 1,55 | 64 455 | 0,3+8,2 |
| pequenos | `uring h=1 qd=64 iowq=4` | 1,47 | 68 143 | 0,3+4,7 |
| pequenos | `uring h=4 qd=32` | 1,46 | 68 297 | 0,5+11,4 |
| pequenos | `uring h=4 qd=32 iowq=2` | 1,29 | 77 343 | 0,5+7,5 |
| pequenos | `uring h=4 qd=32 iowq=2 --hash` | 1,27 | 78 724 | 0,9+7,5 |
| pequenos | `uring h=8 qd=16 iowq=1` | 1,26 | 79 069 | 0,6+7,7 |
| codigo | `sync` | 1,33 | 26 359 | 0,2+1,1 |
| codigo | `pool h=8` | 0,42 | **84 269** | 0,3+1,2 |
| codigo | `pool h=8 --hash` | 0,45 | 77 735 | 0,4+1,3 |
| codigo | `compio h=4 qd=16` | 0,51 | 68 269 | 0,3+2,9 |
| codigo | `uring h=4 qd=32 iowq=2` | 0,42 | 82 417 | 0,2+2,0 |
| codigo | `uring h=4 qd=32 iowq=2 --hash` | 0,47 | 74 991 | 0,4+2,0 |

Estas cifras incluyen el escaneo (0,45 s en `pequenos`). Solo contando la copia, el pool de 8 hilos llega a unos 145 000 ficheros/s.

### Pruebas de diagnóstico (una sola pasada)

Para separar costes en `pequenos`, Btrfs → Btrfs. Se hicieron durante el desarrollo, con carga de 5 a 45: valen como orden de magnitud.

| Prueba | Ficheros/s |
|---|---:|
| Solo crear ficheros vacíos, 1 hilo / 8 hilos | 24 100 / 26 300 |
| Copiar con el origen ya en caché, 1 / 8 / 32 hilos | 7 700 / 8 300 / 8 200 |
| Igual, repartiendo el orden entre las 100 carpetas (`--intercalar`), 8 / 32 hilos | 8 450 / 8 330 |
| Destino sin compresión (`chattr +m`), 1 / 8 hilos | 10 200 / 11 800 |
| Solo leer en frío, 1 / 8 / 32 hilos | 10 100 / 24 800 / 62 700 |

## Análisis: qué limita cada caso

**Ficheros pequeños en Btrfs: el sistema de ficheros.** Con el origen en caché, la copia sigue en 8 000/s con 1, 8 o 32 hilos, y crear ficheros vacíos topa en unos 25 000/s sin escalar. Que los hilos trabajen en carpetas distintas no cambia nada, así que no es el cerrojo de la carpeta: es la serialización interna de Btrfs al crear inodos y entradas (transacción y árbol de metadatos). Con más hilos, el proceso gasta más CPU de sistema (de 10 a 17 s) para el mismo resultado: los hilos esperan en cerrojos. io_uring y compio gastan todavía más (18-26 s) porque sus hilos io-wq compiten igual y hay más hilos. Escribir datos cuesta más que crear: el bloque inline comprimido, la reserva de espacio para la escritura diferida y la compresión zstd. Sin compresión se ganan un 30-40 % (10 000-12 000/s). La CPU de la compresión y del cifrado LUKS va a kworkers y no aparece en el proceso.

**Lectura de ficheros pequeños en frío: latencia del disco, que se oculta con paralelismo.** Un hilo lee 7 600-10 000 ficheros/s, unos 100 µs por fichero, la latencia de una lectura aleatoria en un QLC con LUKS. Con 32 peticiones en vuelo sube a 50 000-63 000/s. Pool, compio e io_uring llegan a la misma cifra con profundidad suficiente; un solo anillo io_uring con 64 en vuelo se queda en 21 000/s porque solo tiene un hilo para el resto del trabajo.

**El coste de la API: los hilos ganan.** En tmpfs, sin disco ni Btrfs, el pool de 8 hilos (87 000/s) supera al io_uring propio (79 000/s en su mejor configuración) y a compio (69 000/s). Motivo: `openat` con `O_CREAT`/`O_TRUNC` no se puede hacer sin bloquear, y el núcleo lo manda siempre a un hilo io-wq. El anillo acaba siendo un pool de hilos del núcleo con más saltos: cada fichero cruza al menos dos veces de hilo. Sin límite, io-wq crea muchos hilos que compiten (de 8 a 11 s de CPU de sistema frente a 5 del pool); limitarlos con `register_iowq_max_workers` mejora un 13 %, pero no alcanza al pool. compio añade a eso su ejecutor de tareas y el reparto de buffers. La cadena enlazada de seis operaciones funciona bien (una sola llamada al sistema por lote), pero no hay mucha ganancia que recoger: el coste está en la apertura y la creación, no en el cambio de modo.

**Ficheros grandes: el disco, con mucho ruido.** El cuello es la escritura del QLC (110-570 MB/s según el estado de la caché SLC). Las diferencias entre backends no superan el ruido entre repeticiones. Lo único que se ve con cierta consistencia es que conviene solapar lectura y escritura: el io_uring con dos buffers (391 MB/s) y el pool con un hilo por fichero (567 MB/s) superan a compio, que en este spike lee y escribe en serie dentro de cada fichero (173 MB/s). Es una diferencia del diseño, no de la biblioteca, y un pool de hilos la consigue con un hilo lector y otro escritor por fichero, o con varios ficheros a la vez. **O_DIRECT fue más lento** (240 MB/s): en Btrfs desactiva la compresión, escribe sin agrupar y obliga a esperar a cada bloque. Queda para la verificación sin caché del destino (Fase 1), no para la copia.

**BLAKE3** cuesta de 0,5 a 1 s de CPU por cada 450 MB (más de 1 GB/s por hilo con buffers pequeños) y se reparte entre los hilos. En los casos paralelos la diferencia no llega al 3 %. Con un solo hilo, en `codigo` aparece un 25 %, pero el rango de esa medida (8,4-15,7 s) es ruido del disco.

**Clonado**: FICLONE con 8 hilos hace 22 000 ficheros/s, la misma cifra que xcp y fcp en la línea base. En Btrfs es el camino que hay que tomar siempre que origen y destino compartan sistema de ficheros.

### Consecuencia para los objetivos

En LUKS + Btrfs con compresión, copiar 100 000 ficheros pequeños con datos tiene un techo de unos 8 000-12 000/s que no depende de la API. La meta de ≥ 30 000/s en `pequenos` hay que medirla en sistemas de ficheros que creen ficheros más deprisa (ext4, XFS, NTFS, APFS) o reformularla como «≥ 1,5× el mejor copiador que copie datos en el mismo sistema». Aquí Copyza ya está en 1,45× sobre rsync y 2,2× sobre `cp --reflink=never`. Cuando se puede clonar, la cifra que cuenta es la del clonado (22 000/s).

## Portabilidad y mantenimiento

| | Pool de hilos propio | compio | io_uring / IoRing propios |
|---|---|---|---|
| Linux | Llamadas bloqueantes: `openat`, `read`, `write` | io_uring; con el driver «fusion» cae a polling si el núcleo lo prohíbe (`io_uring_disabled`, algunos contenedores) | io_uring; hace falta alternativa si está desactivado |
| Windows | `CreateFileW`, `ReadFile`, `WriteFile` en hilos: lo que hacen Robocopy `/MT` y FastCopy | IOCP para leer y escribir; **abrir y cerrar van a un pool de hilos** (`OpType::Blocking`) | IOCP o IoRing (Windows 11; escritura y flush solo en versiones recientes): un segundo backend entero |
| macOS | `open`, `read`, `write` en hilos; `F_NOCACHE`, `fcopyfile` y `clonefile` se llaman directamente | Driver de polling: **todas las operaciones de fichero son `Decision::Blocking`**, o sea, un pool de hilos detrás de una capa async | kqueue no sirve para ficheros normales: acabaría siendo un pool de hilos |
| Código | Sencillo, sin async, depurable con cualquier herramienta | Contagia `async` a todo el motor; buffers con propiedad (`BufResult`) | El más complejo: estados, cadenas, `unsafe` en cada SQE |
| Riesgo | Ninguno externo | Versión 0.x con cambios incompatibles cada 3-4 meses (0.16 sep. 2025, 0.17 dic. 2025, 0.18 ene. 2026, 0.19 may. 2026, 0.20 en beta). Unos 2 000 estrellas y 440 000 descargas en 90 días, pero un solo autor firma unos dos tercios de los commits | `io-uring` es estable y está mantenido por tokio-rs (0.7.17, nov. 2026); el código de encima es nuestro |

compio es un buen proyecto y está activo, pero en un copiador no aporta lo que promete: en macOS y para abrir y cerrar en Windows ya es un pool de hilos; en Linux, io_uring no ganó al pool en ninguna medida, y sus operaciones de fichero no exponen cadenas enlazadas ni descriptores directos, que son lo único que distingue a io_uring en este caso. Elegirlo obligaría a escribir el motor en `async` y a seguir sus versiones 0.x, para quedar por detrás del pool.

## Recomendación para la Fase 1

1. **Motor sobre un pool de hilos con llamadas bloqueantes**, el mismo código en los tres sistemas, con `rustix` en Unix y `windows-sys` en Windows para lo que std no da (O_DIRECT y `F_NOCACHE`, `fadvise`, `fallocate`, `FICLONE`, `clonefile`, `FSCTL_DUPLICATE_EXTENTS_TO_FILE`). Paralelismo inicial de 8 en NVMe (más no ganó nada aquí; en lectura en frío llegan a hacer falta 32), 1 en HDD y ajustable por el optimizador.
2. **Lectura única con BLAKE3 en el hilo que lee**: el buffer que vuelve de `read` se pasa al hasher y después a `write`, sin copias. Para ficheros grandes, un hilo por fichero con dos buffers (leer el trozo i+1 mientras se escribe el i) y, si hace falta, varios ficheros a la vez. Para trocear un fichero enorme entre varios hilos sin perder el hash, BLAKE3 permite hashear subárboles por separado y unirlos (`blake3::hazmat`), con trozos de tamaño potencia de dos.
3. **Un trait de backend por lotes**, para que io_uring o IoRing puedan entrar en la Fase 2 sin tocar el motor. Solo se activan si ganan al pool en ext4, XFS o NTFS (o en lectura de ficheros grandes con varios buffers), medidos con este mismo spike.
4. **No usar compio en el motor.** Volver a mirarlo solo si se necesita red async (en la Fase 5 se usará `quinn`, que va con tokio).
5. **Clonar siempre que se pueda** (22 000/s frente a 8 000/s) y dejar O_DIRECT para la verificación del destino.
6. Para la Fase 2 quedan dos optimizaciones que valen para cualquier backend: abrir con `openat` relativo al descriptor de la carpeta en vez de rutas completas, y que el escáner emita trabajo antes de terminar (el escaneo es 0,47 s de los 12,2 en `pequenos`).

### Forma del trait (copyza-io)

```rust
/// Un fichero que copiar. El planificador ya decidió la estrategia.
pub struct Trabajo {
    pub id: u64,
    pub origen: RutaRelativa,          // carpeta (descriptor abierto) + nombre
    pub destino: RutaRelativa,
    pub tamano: u64,                    // del escaneo
    pub estrategia: Estrategia,         // Clonar | Kernel | Flujo { directo: bool }
}

/// Lo que pasa con cada trozo leído: hash, progreso y diario, en orden.
pub trait Observador: Send {
    fn trozo(&mut self, id: u64, desplazamiento: u64, datos: &[u8]);
    fn terminado(&mut self, id: u64, resultado: io::Result<u64>);
}

/// Backend de E/S. Recibe lotes y devuelve cuando todos han terminado.
/// El pool llama a esto desde cada hilo con lotes pequeños; un backend
/// io_uring puede meter el lote entero en un anillo.
pub trait Backend: Send + Sync {
    fn nombre(&self) -> &'static str;
    fn capacidades(&self, volumen: &Volumen) -> Capacidades; // clonar, directo, offload…
    fn copiar_lote(
        &self,
        lote: &[Trabajo],
        buffers: &mut PoolDeBuffers,    // alineados, reutilizados
        obs: &mut dyn Observador,
    );
}
```

- **Lectura única**: el backend llama a `obs.trozo()` con cada buffer recién leído y **antes** de reutilizarlo, en orden de desplazamiento dentro de cada fichero. El observador de copyza-core actualiza el `blake3::Hasher` del fichero, el progreso y el diario. La escritura puede ir antes o después, porque el buffer no cambia hasta que vuelve al pool. Si un backend lee fuera de orden, tiene que reordenar los trozos antes de llamar al observador (o usar `hazmat` por subárboles).
- **Síncrono a propósito**: un hilo del pool llama a `copiar_lote` y bloquea. Un backend io_uring hace lo mismo con su anillo (envía, espera CQE y llama al observador desde el mismo hilo), así que el motor no necesita `async`.
- **Por lotes**: los pequeños van en lotes de 16-64 (lo que el pool consume de una vez y lo que un anillo puede enviar en una llamada); los grandes, de uno en uno.

## Limitaciones

- Un solo sistema de ficheros (LUKS + Btrfs con compresión) en un SSD QLC casi lleno y sin TRIM: no se sabe cuánto ganaría io_uring en ext4 o XFS, donde crear ficheros es más barato. Hay que repetirlo allí y en Windows y macOS antes de cerrar la Fase 2.
- Caché vaciada con fadvise, sin sudo: los metadatos del origen seguían en memoria, así que la lectura en frío es algo optimista.
- El otro agente compiló durante casi toda la tanda de Btrfs (carga 5-90). En ficheros pequeños los rangos son estrechos; en `grandes` y `mezcla` el ruido del disco domina y esas filas no permiten ordenar backends.
- El backend de compio es una implementación directa de su API. Con tareas que solapen lectura y escritura dentro de cada fichero mejoraría en ficheros grandes, pero en pequeños el límite es el mismo.
- La CPU de compresión y cifrado de Btrfs y dm-crypt (kworkers) no se atribuye al proceso; se ve solo en la columna de CPU del sistema, contaminada por el otro agente.
