# Diseño de la Fase 2: rendimiento local

Documento de trabajo de la Fase 2 ([PLAN](../PLAN.md) §3). Parte de las medidas de Copyza al cerrar la Fase 1 ([benchmarks](../benchmarks.md#copyza-al-cerrar-la-fase-1)) y del [spike de E/S](../investigacion/06-spike-io.md). Para cada tarea del plan fija qué se hace, dónde, cómo se mide que mejora y qué no se puede probar en la máquina de desarrollo, y lo reparte en paquetes que pueden avanzar en paralelo sin pisarse (como §9 de [fase1](fase1.md)).

Siguen valiendo las reglas de §1 de [fase1](fase1.md): cada paquete edita solo sus ficheros (§5.1), las dependencias nuevas se añaden a `[workspace.dependencies]` coordinándolo, MSRV 1.94, `unsafe` solo en copyza-io y con `// SAFETY:`, y todo en español. **Ningún paquete puede debilitar las garantías de la Fase 1**: la batería de integridad (`--ignored`) tiene que seguir pasando y cada punto nuevo del ciclo de vida lleva su `PuntoDeFallo`.

## 1. Punto de partida: qué dicen las medidas

Medida del 2026-12-20 en el portátil de desarrollo (NVMe QLC, LUKS + Btrfs `zstd:1`), corpus a escala 1, mediana de 3:

| Conjunto | Copyza | cp (clona) | xcp / fcp (clonan) | cp-sin-clonar / rsync (datos) |
|---|---:|---:|---:|---:|
| grandes (4 GiB) | 0,35 s | 0,25 s | 0,30 / 0,35 s | 20,6 / 13,5 s |
| video (4,9 GiB) | 0,18 s | 0,06 s | 0,05 / 0,04 s | 23,6 / 17,9 s |
| pequenos (100 000) | **764/s** | 11 377/s | 22 586 / 26 398/s | 4 054 / 5 713/s |
| codigo (35 000) | **900/s** | 10 345/s | 21 021 / 25 612/s | 3 441 / 4 642/s |
| mezcla (10 002) | **941/s** | 6 884/s | 17 993 / 19 517/s | 346 / 363/s |

1. **El `fsync` por fichero domina todo lo demás.** Con muchos ficheros Copyza es 12-35 veces más lento que los copiadores que también clonan, y hasta más lento que los que copian datos. La causa está aislada: un script que clona con 8 hilos hace 835 ficheros/s con `fsync` por fichero y 8 254/s sin él. Con `syncfs` cada 4 096 ficheros recupera el 80 % de la velocidad sin sincronizar (5 157 frente a 6 285/s en el script). Es, con diferencia, la palanca de mayor impacto.
2. **Clonar funciona**: con pocos ficheros grandes empata con los demás. Quedan 0,1 s de coste fijo (diario, escaneo, `fsync` de cada fichero) que solo se notan en copias cortas.
3. **La verificación normal no cuesta nada si todo se clona**; la completa cuesta lo que tarda en releer origen y destino sin caché (~1,4 GB/s aquí: +5,8 s en `grandes`).
4. **No se puede medir el camino de datos propio** (lectura única + BLAKE3 + relectura sin caché) en el mismo Btrfs, porque la CLI no deja desactivar el clonado. Tampoco hay HDD, USB, un segundo disco, otros sistemas de ficheros, sudo, `perf` ni `strace` en esta máquina.

Consecuencia para el orden: primero lo que deja medir (B) y la sincronización agrupada (A); después el camino por fichero (E), que acerca a xcp y fcp; el resto (discos físicos, colas, HDD, USB, modo discreto) no tiene aún medida aquí y se valida con el protocolo de §4.

## 2. Objetivos del §2 que aplican

| Objetivo (§2 del plan) | Estado al cerrar la Fase 1 | En la Fase 2 |
|---|---|---|
| Fichero grande SSD→SSD ≥ 95 % del límite del disco | Sin medir: en el mismo Btrfs se clona (0,35 s); no hay segundo disco | **Revisar la definición**: «límite» = escritura secuencial con `fsync` del disco de destino medida con `dd`/`fio` (`oflag=direct`, 4 GiB) y copia entre dos discos distintos. Se mide en la máquina del usuario (§4.3). Aquí solo se comprueba con `--estrategia flujo` que Copyza no queda por debajo de `cp-sin-clonar` en el mismo disco |
| 100 000 pequeños en NVMe ≥ 1,5× Robocopy `/MT` y FastCopy | Sin medir (Windows) | Se mantiene. Comparación relativa en la CI de Windows (§4.2) y medida definitiva en la máquina Windows del usuario |
| 100 000 pequeños copiando datos en Linux ≥ 1,5× el mejor que copie datos (≥ 8 400/s en este Btrfs) | Sin medir (no se puede desactivar el clonado) | Se mantiene para el camino de datos (`--estrategia flujo`): **≥ 8 400/s en `pequenos`** aquí y ≥ 1,5× rsync en ext4/XFS (imágenes, §4.1) |
| «Siempre que se pueda, clonar» | Cumple, pero a 764/s | **Añadir un objetivo para el clonado**: en `pequenos` ≥ 20 000/s en este Btrfs (≥ 0,9× xcp; cp hace 11 400 y fcp 26 400). Aceptación mínima de A: ≥ 11 400/s (igualar a `cp`) |
| Muchos ficheros en HDD ≥ 2× TeraCopy | Sin medir | Se mantiene. Solo en la máquina del usuario (Windows + HDD); en Linux, como sustituto, ≥ 2× rsync en HDD |
| Copia + verificación: una lectura del origen y verificación real sin caché | Cumple en diseño (tests de la Fase 1); coste de `--verificar` completo medido | Medir el coste de la verificación normal en el camino de datos: **≤ 15 % sobre `--verificar=ninguna`** en `pequenos` y `mezcla` con `--estrategia flujo` |
| Cero pérdidas de datos | Batería de integridad en verde | No negociable: A y F añaden puntos de fallo y la batería se amplía |
| Arranque, memoria, red | — | No aplican a la Fase 2 |

El objetivo de ≥ 30 000 ficheros/s copiando datos que aparece en la observación 2 de la línea base ya se descartó (ver [06-spike-io](../investigacion/06-spike-io.md)); no se usa.

## 3. Tareas, ordenadas por impacto medido

### 3.1 Sincronización agrupada (+ reserva previa) — impacto medido: 10-30× con muchos ficheros

**Qué.** Implementar `Sincronizacion::Agrupada` y hacerla la opción por defecto. En lugar de `fsync` de cada temporal en el backend y `fsync` de cada carpeta en el hilo del diario, una etapa nueva, el **sincronizador**, junta los temporales recién escritos y los hace duraderos de una vez:

```
Ejecutores ──▶ Sincronizador ──▶ Verificadores ──▶ Diario
 (sin fsync)    grupo: ≤ 4 096 ficheros,          (renombran)   grupo: syncfs del volumen de
                ≤ 256 MiB o ≤ 250 ms;                            destino en lugar de fsync por
                syncfs(destino) y suelta el grupo                carpeta; después, transacción
```

- Las **invariantes de §3.1 de fase1 no cambian**: el nombre final solo aparece por el renombrado de un temporal completo, **sincronizado** y verificado; el diario solo anota `hecho` cuando el renombrado es duradero. Lo único que cambia es que la sincronización se paga una vez por grupo. Un corte antes del primer `syncfs` deja temporales (se rehacen al reanudar, como ahora); entre el renombrado y el segundo `syncfs`, nombres finales sin anotar, que la reanudación ya compara por hash (§4.3 de fase1).
- La verificación sin caché va **después** del `syncfs`: así lee lo que hay en el disco y no páginas sucias.
- Ficheros ≥ 64 MiB: `fsync` propio, en el ejecutor (su coste se reparte entre muchos bytes y no conviene que un `syncfs` arrastre gigas). Entre 1 y 64 MiB se arranca la escritura pronto (`sync_file_range(WRITE)` en Linux) para que el `syncfs` del grupo no se encuentre con todo pendiente.
- **Por plataforma**: Linux `syncfs(fd de la carpeta de destino)`. macOS: `fsync` normal de cada fichero (barato: no vacía la caché del disco) y **un** `F_FULLFSYNC` por grupo sobre cualquiera de ellos (vacía la caché de todo el disco). Windows (revisado el 2026-12-21 con medidas de la CI, ver abajo): con administrador, `FlushFileBuffers` del volumen (`Completa`); sin él, `FlushFileBuffers` por fichero en el sincronizador, **de uno en uno** (`FicheroEnSerie`).
- **Windows, en detalle** (rama `windows-pequenos`; medidas en «Windows con ficheros pequeños» de [benchmarks](../benchmarks.md)). Hasta entonces Windows devolvía `No`: sin sincronizador, cada ejecutor vaciaba su temporal a la vez que los demás, y en NTFS varios `FlushFileBuffers` simultáneos de ficheros recién escritos cuestan ~4,2 ms cada uno frente a ~0,3 ms en serie; con el renombrado con `MOVEFILE_WRITE_THROUGH` (~0,3 ms más, que tampoco se reparte entre hilos), Copyza iba a 130-160 ficheros/s frente a 2 000-4 000 de Robocopy.
  - *Con administrador* (`sincronizacion_volumen` abre el volumen con permiso de escritura): `Completa`, un `FlushFileBuffers` del volumen por grupo (como `Write-VolumeCache` y `sync` de Sysinternals: datos y metadatos de todos los ficheros del volumen, también los ya cerrados, y la caché del disco). Los temporales que cubre se renombran **sin** `MOVEFILE_WRITE_THROUGH` (`SistemaFicheros::renombrar_sin_esperar`): el diario ya espera a que una sincronización completa de su volumen **empezada después** de la confirmación termine antes de anotarlos, como con `syncfs`. Si después el diario no puede vaciar el volumen, la tarea falla (no cae a sincronizar carpetas, que en Windows no hace nada).
  - *Sin administrador*: `FicheroEnSerie` (nuevo): hay sincronizador, pero sincroniza cada temporal con `FlushFileBuffers`, de uno en uno; los renombrados siguen con write-through, como en la Fase 1. `COPYZA_WINDOWS_SIN_VOLUMEN=1` fuerza este modo para medirlo como administrador. En unidades de red, `No`.
  - **La garantía no cambia**: cada temporal está en el disco antes de verificarlo y renombrarlo, y el diario solo anota `hecho` cuando el renombrado es duradero. Lo único nuevo es quién lo hace duradero (el vaciado del volumen en lugar del write-through de cada renombrado), con el mismo mecanismo de cobertura que en Linux. Los tests de `sincronizacion.rs` cubren los dos modos y el fallo del vaciado tras renombrar sin esperar.
  - **DACL**: si la del origen no está protegida y todas sus entradas son heredadas, no se fija en el destino: al fijarla sin protección Windows quita las heredadas y pone las de la carpeta de destino, que es lo que el temporal ya tiene desde que se creó en ella. Ahorra abrir el destino y `SetSecurityInfo` (de 120 a 69 µs por fichero en metadatos de ACL). Única diferencia: si la carpeta de destino no tiene entradas heredables, el fichero se queda con la DACL por defecto de quien copia en lugar de una vacía.
- **Riesgo de `syncfs`**: vacía también lo que escriban otros procesos en el mismo sistema de ficheros. Se mide su duración; si un `syncfs` pasa de 2 s, el grupo siguiente se sincroniza fichero a fichero en paralelo (`fdatasync`) y se emite un aviso de nivel 3.
- **Reserva previa**: ya existe (`fallocate(KEEP_SIZE)`, se salta en Btrfs; `F_PREALLOCATE`; `FileAllocationInfo`). Se revisa con medidas en ext4/XFS: fragmentación (`filefrag`) y tiempo de `mezcla` con y sin reserva.

**Dónde.** copyza-core: `sincronizador.rs` (nuevo), `ejecutor.rs` (`sincronizar: false` en modo agrupado y envío al sincronizador), `verificar.rs`, `hilo_diario.rs`, `contexto.rs` (canal nuevo y contador `cola_sincronizacion` en `motor` del evento `progreso`, campo opcional), `pruebas.rs` (puntos de fallo `AntesDeSincronizarGrupo`, `TrasSincronizarGrupo`). copyza-io: `SistemaFicheros::sincronizar_volumen(&Path)` con implementación por defecto que devuelve `NoImplementado` (no rompe a nadie) y la nativa en `plataforma/*`.

**Cómo se mide.** `pequenos`, `codigo` y `mezcla` con `copyza` (agrupada) frente a `copyza-fichero` (`--sincronizacion fichero`, paquete B), clonando y con `--estrategia flujo`. Objetivo: `pequenos` clonando ≥ 11 400/s (mínimo) y ≥ 20 000/s (meta); `pequenos` con flujo ≥ 8 400/s. Barrido de los tamaños de grupo (1 024, 4 096, 16 384 ficheros; 100, 250, 1 000 ms) para fijar los valores por defecto.

### 3.2 Poder medir: estrategia forzada, sincronización elegible y CPU — sin impacto propio, desbloquea todo lo demás

**Qué.**
- CLI: `--estrategia auto|clonar|nucleo|flujo` (por defecto `auto`; con `flujo`, nunca clona ni usa `copy_file_range`) y `--sincronizacion agrupada|fichero`. Se documentan como opciones avanzadas.
- copyza-core: `Opciones::estrategia` (`Auto` o una `Accion` forzada; el planificador la respeta en §2.4 de fase1 salvo `Renombrar`) y, de una vez, el resto de opciones de la Fase 2 para que nadie más toque `opciones.rs`: `orden_fisico: Auto|Si|No`, `discreto: bool`, `limite_bytes_s: Option<u64>`.
- copyza-bench: en el catálogo, `copyza-sin-clonar` (`--estrategia flujo`), `copyza-flujo-sin-verificar` y `copyza-fichero`; en el JSON, CPU de usuario y de sistema de cada copia (`getrusage(RUSAGE_CHILDREN)` antes y después), que hace de perfil mínimo sin `perf`.

**Dónde.** copyza-cli (`main.rs`), copyza-core (`opciones.rs` y la función de elección de acción de `planificador.rs`), copyza-bench.

**Cómo se mide.** No mejora nada por sí sola. Aceptación: la tabla de §1 se puede repetir con las variantes nuevas y la CPU aparece en el JSON.

### 3.3 Camino rápido por fichero (y backends por lotes) — impacto esperado: de ~8 000 a ~20 000/s clonando

**Qué.** Una vez quitado el `fsync`, el coste por fichero son las llamadas al sistema y las búsquedas de rutas. xcp y fcp llegan a 22 000-26 000/s clonando; el script de Python sin `fsync`, a 6 000-8 000.
- **Descriptores relativos**: abrir origen y temporal con `openat` relativo al descriptor de su carpeta (caché de descriptores de carpeta por ejecutor, LRU de ~64), y `renameat`, `fchmodat`, `utimensat` con el mismo descriptor. El planificador agrupa los lotes por carpeta (ya ocurre casi siempre por el orden del escáner).
- **Menos llamadas**: el clonado hoy reabre el temporal por ruta para el `fsync` (`sincronizar_ruta`); con la sincronización agrupada desaparece. Los metadatos se aplican sobre el descriptor abierto (`fchmod`, `futimens`, `flistxattr`/`fgetxattr`/`fsetxattr`) en lugar de por ruta, y se salta `llistxattr` si el origen no tiene xattrs (un `flistxattr` con tamaño 0 lo dice).
- **Escáner**: `getdents64` + `statx` con solo los campos necesarios, relativo al descriptor de la carpeta (`openat2`/`fstatat`); el `lstat` del destino en el planificador se evita cuando la carpeta de destino se acaba de crear (no puede haber conflicto).
- **Paralelismo por clase de dispositivo**: lo fija D; aquí, que el número de hilos se pueda cambiar sin reconstruir el pool.
- **io_uring (Linux) e IoRing (Windows 11)**: backend opcional detrás de la feature `io-uring`, solo si gana al pool con estas mejoras ya hechas por ≥ 10 % en ext4 o XFS (imágenes de §4.1 o la CI). En Btrfs no ganó en el spike y no se espera que gane: el límite es el sistema de ficheros. Si no gana, se documenta y se cierra la tarea del plan con la medida.

**Dónde.** copyza-io (`backend.rs` salvo el flujo de datos, `metadatos.rs`, `sistema.rs`, `plataforma/unix.rs` y `linux.rs`, y un `uring.rs` nuevo si llega); copyza-core `escaner.rs`.

**Cómo se mide.** `pequenos` y `codigo` clonando y con flujo; CPU de sistema por fichero (paquete B); llamadas al sistema por fichero contadas con `strace -c` en la CI (Ubuntu lo tiene) o con un `SistemaFicheros` de prueba que cuenta. Objetivo: ≥ 20 000/s clonando en `pequenos` aquí (junto con A) y ≤ 12 llamadas al sistema por fichero clonado.

### 3.4 Disco físico de cada volumen — impacto: habilita D, F, G y H

**Qué.** Para cada ruta, la lista de discos físicos que hay debajo y su clase:

```rust
pub struct DiscoFisico {
    pub id: IdDisco,                 // estable mientras esté conectado (major:minor del disco entero, número de disco en Windows, BSD name en macOS)
    pub clase: ClaseDisco,           // Nvme | Ssd | Hdd | Usb | Red | Memoria | Desconocido (#[non_exhaustive])
    pub rotacional: Option<bool>,
    pub extraible: bool,
    pub modelo: Option<String>,      // para la interfaz y el informe
    pub planificador_es: Option<String>, // Linux: none, mq-deadline, kyber, bfq (H lo necesita)
}
// Método nuevo con implementación por defecto (vacía), sin cambiar InfoVolumen:
fn discos(&self, ruta: &Path) -> Result<Vec<DiscoFisico>, ErrorIo>;
```

- **Linux**: `statx` → `st_dev`; para Btrfs (dispositivo anónimo) se busca el punto de montaje en `/proc/self/mountinfo` y se usa `/sys/fs/btrfs/<fsid>/devices/*`; para el resto, `/sys/dev/block/<maj:min>`. Desde ahí se baja por `slaves/` (dm-crypt, LVM, md-RAID) hasta las hojas y se sube de partición a disco entero. Clase: nombre `nvme*` → NVMe; `queue/rotational` = 1 → HDD; la ruta real del dispositivo contiene `/usb` → USB (aunque sea un SSD); `zram`, `loop` sobre tmpfs → Memoria; NFS/SMB/FUSE → Red/Desconocido. La función recibe la raíz de `/sys` y `/proc` como parámetro para probarla con árboles falsos.
- **macOS**: `statfs` → `f_mntfromname` (`/dev/diskNsM`) y IOKit (`IOBSDNameMatching` → propiedades `Device Characteristics` > `Medium Type`, `Protocol Characteristics` > `Physical Interconnect`: USB, Thunderbolt, PCI-Express). APFS: contenedor → almacén físico (`IOMedia` padre). FFI directa en copyza-io (sin crates nuevos si se puede; si no, coordinar).
- **Windows**: `GetVolumePathName` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` (volumen → discos, cubre volúmenes distribuidos y espacios de almacenamiento) y, por disco, `IOCTL_STORAGE_QUERY_PROPERTY` con `StorageDeviceSeekPenaltyProperty` (HDD o no) y `StorageDeviceProperty` (`BusType`: NVMe, USB, SATA, SAS, iSCSI…).

**Dónde.** copyza-io: `dispositivo.rs` (nuevo, tipos y lógica común) y `plataforma/{linux,macos,windows}.rs` (solo funciones nuevas). copyza-core: el evento `inicio` y `estrategia` ganan campos opcionales con la clase de los discos (§7 de fase1: añadir campos opcionales no sube `v`), en `evento.rs`.

**Cómo se mide.** Corrección, no velocidad: árboles de `/sys` grabados de casos reales (este portátil: NVMe bajo LUKS bajo Btrfs; además, a recoger del usuario o fabricados: HDD SATA, USB, LVM sobre md-RAID1 de dos HDD, Btrfs de dos discos, loop) con la respuesta esperada. En la CI se comprueba que la detección no falla en los tres sistemas y que la clase del disco de los runners sale como se espera (NVMe o SSD virtual).

### 3.5 Cola por disco físico — impacto: copias entre varios discos y varias tareas a la vez (sin medida aquí)

**Qué.**
- **Dentro de una tarea**: cada lote lleva una clave de cola = conjunto de discos de origen ∪ discos de destino. Hay un grupo de ejecutores por clave, con su paralelismo según la clase más lenta de la clave: NVMe 8 (16 para leer ficheros pequeños en frío), SSD SATA 4, HDD 1 (2 si el lote es de ficheros pequeños y el origen está ordenado, F), USB 2, Red 4, Memoria 8, Desconocido 8. Claves disjuntas van en paralelo; las que comparten disco se reparten el disco (el disco compartido manda).
- **Entre tareas** (dos `copyza cp` o dos ventanas): en discos HDD y USB, un cerrojo por disco (`flock` sobre `$XDG_RUNTIME_DIR/copyza/disco-<id>.lock`; en Windows, un mutex con nombre `Local\copyza-disco-<id>`). La segunda tarea espera en estado `en_cola` (estado nuevo, emitido como evento `estado`) y empieza cuando la primera suelta el disco. En SSD y NVMe no se encadena (no pierden con la concurrencia).
- `--hilos N` sigue mandando si se da.

**Dónde.** copyza-core: `coordinador.rs` (grupos de ejecutores), `planificador.rs` (clave de cola en el lote; ganchos de F), `contexto.rs`, `mando.rs` (estado `en_cola`), y `cola_discos.rs` (nuevo, cerrojos entre procesos).

**Cómo se mide.** Aquí solo hay un disco: se prueba con dobles (`BackendConLatencia` en `pruebas.rs`: latencia y concurrencia máxima por «disco» simulado) que dos orígenes en discos distintos van en paralelo y dos en el mismo HDD van en serie, y que dos procesos sobre el mismo «HDD» se encadenan. Velocidad real: protocolo de §4.3 (dos HDD, HDD + SSD, dos tareas al mismo HDD: la suma encadenada tiene que tardar menos que las dos a la vez).

### 3.6 Bloques y buffers adaptativos, doble buffer y caída de velocidad en USB — impacto: ficheros grandes y USB (medible aquí en parte)

**Qué.**
- **Doble buffer** en el flujo (pendiente de la Fase 1, §2.3): en ficheros ≥ 8 MiB, lectura del trozo i+1 mientras se escribe el i (dos buffers, un hilo lector auxiliar por fichero grande o `pread` adelantado), manteniendo el orden de entrega al observador.
- **Tamaño de bloque por clase**: 1 MiB en NVMe/SSD; 4 MiB en HDD y USB; 8 MiB en red. Lo fija el coordinador al crear el `PoolDeBuffers` de cada grupo de ejecutores (D aplica el valor que expone este paquete).
- **Caída de velocidad** (caché SLC de USB y de SSD QLC/TLC como el de esta máquina): ventana móvil de la velocidad de escritura por disco de destino; si tras ≥ 1 GiB escrito cae por debajo del 50 % de la mediana de la ventana durante ≥ 5 s, aviso `caida_velocidad` (velocidad antes y después; nivel 2) y, en USB, el paralelismo de esa cola baja a 1. Es la semilla del optimizador de la Fase 6: solo detecta y aplica esta regla.

**Dónde.** copyza-io: `flujo.rs` (nuevo; `backend.rs` solo cambia la llamada) y `buffer.rs`. copyza-core: `ritmo.rs` (nuevo, detector), con el gancho en `coordinador.rs` que pone D.

**Cómo se mide.** Aquí sí: el P3 es QLC y su caché SLC se agota. Copia de 30-40 GiB incompresibles con `--estrategia flujo` (`video` ×8 o un corpus a escala 8) y comprobación de que el aviso sale cuando la escritura cae (contrastado con `iostat` o `/proc/diskstats`). Doble buffer: `grandes` y `video` con `--estrategia flujo` hacia tmpfs (aísla la lectura) y en el mismo disco; objetivo ≥ `cp-sin-clonar` y ≥ 90 % de la escritura secuencial de `dd oflag=direct`. USB real y bloque de 4 MiB: protocolo de §4.3.

### 3.7 Orden físico de lectura en HDD — impacto esperado alto en HDD (sin medida aquí)

**Qué.** Si el origen es un HDD, el planificador retiene una ventana de entradas (hasta 4 096 ficheros o 256 MiB) y la ordena por la posición física del primer extent antes de formar lotes. Posición: Linux `FIEMAP` (`fe_physical` del primer extent; en Btrfs es lógica pero monótona dentro del dispositivo; extents `ENCODED`/`INLINE` van al final o al principio, sin más), macOS `F_LOG2PHYS_EXT`, Windows `FSCTL_GET_RETRIEVAL_POINTERS` (LCN del primer extent). Ficheros sin posición: se dejan en su sitio relativo. Además, en HDD de origen, lectura de pequeños en orden y por carpeta (el orden de inodos en ext4 ayuda: `statx` da el inodo y sirve de aproximación barata si FIEMAP falla).

**Dónde.** copyza-io: `fisico.rs` (nuevo, `posicion_fisica(&File) -> Option<u64>`, con su código por plataforma dentro, para no tocar `plataforma/*` de C). copyza-core: `orden.rs` (nuevo, ventana y orden), con el gancho en `planificador.rs` que pone D y la opción `orden_fisico` de B.

**Cómo se mide.** Aquí: corrección (FIEMAP en Btrfs devuelve posiciones; un fichero en tmpfs, ninguna) y que la ordenación no cambia el resultado de la copia. Velocidad: protocolo de §4.3 con un HDD y un corpus fragmentado a propósito (`copyza-bench corpus` + reescritura intercalada), `--orden-fisico si` frente a `no`. Meta: ≥ 1,5× en `pequenos` desde HDD.

### 3.8 Modo discreto — impacto: convivencia con otros programas (medible aquí solo a medias)

**Qué.** `--discreto`: prioridad baja de E/S y de CPU en todos los hilos del motor.
- Linux: `ioprio_set(IOPRIO_WHO_PROCESS, tid, IOPRIO_CLASS_IDLE)` por hilo y `setpriority`/`SCHED_IDLE` para la CPU. **Ojo**: la prioridad de E/S solo la respetan los planificadores `bfq` (y en parte `mq-deadline`); este portátil usa `kyber` en el NVMe y ahí no tiene efecto. Por eso, si el planificador no la respeta (dato de C), se añade un **limitador propio**: el ejecutor mide su velocidad y la de todo el disco (`/proc/diskstats`); si hay otra E/S en el disco, baja a 1 hilo y a `limite_bytes_s` (por defecto, el 30 % de lo medido sin competencia).
- macOS: `setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, IOPOL_THROTTLE)` y QoS `QOS_CLASS_BACKGROUND`.
- Windows: `SetThreadPriority(THREAD_MODE_BACKGROUND_BEGIN)` (baja CPU, E/S y memoria) en cada hilo.

**Dónde.** copyza-io: `prioridad.rs` (nuevo, por plataforma dentro). copyza-core: aplicación al arrancar cada hilo (gancho en `coordinador.rs`, D) y limitador en `ritmo.rs` (junto al detector de G: lo escribe G, H le pasa los parámetros) — para no compartir fichero, H escribe `limitador.rs` y G lo llama desde `ritmo.rs` si existe. CLI `--discreto` (B).

**Cómo se mide.** Un lector que compite (p. ej. `copyza-bench` leyendo `video` en frío con `cat` o `dd iflag=direct`) mientras Copyza copia `mezcla` con `--estrategia flujo`: velocidad del lector sin copia, con copia normal y con `--discreto`. Meta: el lector conserva ≥ 70 % de su velocidad con `--discreto` y la copia no se para (> 0). Aquí se valida el limitador (kyber); `bfq` y la prioridad de E/S nativa, en la CI (que sí puede cambiar de planificador con sudo en un loop) o en la máquina del usuario.

### 3.9 Comparativas publicadas

Al final, en `docs/benchmarks.md`: la tabla de §1 repetida con todas las variantes, las medidas en imágenes ext4/XFS (§4.1), la tanda de la CI (§4.2) y lo que el usuario mida en sus discos (§4.3), con la línea base de la Fase 0 al lado. Cada objetivo de §2 queda marcado como cumplido, no cumplido (con la causa) o sin medir (con lo que falta).

## 4. Qué no se puede probar en esta máquina y cómo probarlo

No hay HDD, USB, segundo disco, RAID ni LVM; solo un Btrfs sobre LUKS en un NVMe QLC sin TRIM. No hay sudo (la caché se vacía con fadvise, sin metadatos), ni `perf`, `strace` o `bpftrace`. No se pueden crear dispositivos loop sin root: se comprobó que `udisksctl loop-setup` pide autenticación de polkit (`NotAuthorizedCanObtain`), así que **el usuario sí puede** hacerlo desde su sesión con su contraseña.

### 4.1 Imágenes montadas por el usuario (ext4, XFS, NTFS)

Para comparar sistemas de ficheros y backends (io_uring frente al pool, coste por fichero, reserva previa) en la misma máquina. Mide el coste del sistema de ficheros, no el del disco (la imagen vive en el mismo Btrfs y LUKS):

```sh
mkdir -p ~/copyza-img && chattr +C ~/copyza-img              # sin CoW de Btrfs debajo de la imagen
truncate -s 40G ~/copyza-img/ext4.img
mkfs.ext4 -E root_owner=$(id -u):$(id -g) ~/copyza-img/ext4.img   # raíz del FS del usuario, sin chown con sudo
udisksctl loop-setup -f ~/copyza-img/ext4.img                # polkit pide la contraseña una vez
udisksctl mount -b /dev/loopN                                # queda en /run/media/$USER/…
# XFS con reflink: mkfs.xfs -m reflink=1 (hay que instalar xfsprogs) y, tras montar, chown con sudo una vez.
copyza-bench corpus --dir /run/media/$USER/<punto>/corpus --escala 0.5
copyza-bench run --corpus … --destino /run/media/$USER/<punto>/destino --vaciar-cache --verificar
udisksctl unmount -b /dev/loopN && udisksctl loop-delete -b /dev/loopN
```

### 4.2 La CI

Los runners de GitHub tienen sudo sin contraseña y caché vaciable de verdad. Un flujo manual (`workflow_dispatch`, `.github/workflows/bench.yml`) con escala 0,1 y tres repeticiones:

- **Linux**: imágenes loop de ext4, XFS (`reflink=1`), Btrfs y NTFS (`ntfs-3g` y `ntfs3` del núcleo); `drop_caches` real; planificador `bfq` en el loop para el modo discreto; `strace -c` para contar llamadas por fichero (E).
- **macOS**: `hdiutil create -fs APFS` y `-fs HFS+` y `hdiutil attach` sin root; `purge` con sudo.
- **Windows**: VHDX con `diskpart` (el runner es administrador) formateado en NTFS y **ReFS** (Windows Server lo permite): primera prueba del clonado en ReFS, que quedó sin probar en la Fase 1. Robocopy `/MT` como referencia del objetivo de §2.

Los runners son máquinas virtuales con discos compartidos y ruidosos: solo valen las **comparaciones relativas dentro de la misma tanda** (Copyza frente a cp/rsync/Robocopy en el mismo runner), nunca las cifras absolutas.

### 4.3 Protocolo para los discos del usuario

Un apartado nuevo en `docs/benchmarks.md` (lo escribe I) con, para cada caso: corpus (escala), orden exacta, qué anotar y cuánto tarda. Casos:

1. **SSD/NVMe → otro disco** (límite del disco): `dd if=/dev/zero of=<destino>/prueba bs=4M count=1024 oflag=direct conv=fsync` para el límite de escritura; después `grandes` y `video` con `copyza`, `cp` y rsync. Objetivo ≥ 95 %.
2. **HDD** (origen, destino y ambos): `pequenos`, `codigo` y `mezcla`; `--orden-fisico si/no`; dos tareas a la vez sobre el mismo HDD frente a una tras otra. En Windows, TeraCopy a mano (cronómetro, 3 repeticiones).
3. **USB** (memoria barata y SSD externo): 20 GiB incompresibles (`video` a escala 4) para ver la caída de la caché SLC y el aviso; bloque de 1 frente a 4 MiB.
4. **Windows NVMe**: `pequenos` con Copyza, Robocopy `/MT:16` y FastCopy, con y sin exclusión de Defender en las carpetas (anotarlo).
5. **Modo discreto**: el de §3.8 con un HDD y el planificador por defecto de la distribución.

Antes de medir: TRIM activo en el SSD (aquí sigue sin él), carga < 2, sin compilaciones ni descargas, y anotar planificador de E/S y ocupación del disco.

## 5. Paquetes de trabajo

**B** va primero porque toca `opciones.rs` y la CLI de todos (1-2 días). **A, C y E** empiezan a la vez sobre B. **D** empieza con la API de C en un stub (la firma de `discos()` y `DiscoFisico` se fija el primer día) y después de que A integre su cambio de `contexto.rs`. **F, G y H** empiezan cuando C tiene la clase de disco, cada uno en sus ficheros nuevos; los ganchos en `planificador.rs` y `coordinador.rs` los pone D (son una línea cada uno). **I** cierra.

### 5.1 Propiedad de ficheros

| Fichero | Dueño | Otros |
|---|---|---|
| copyza-core `opciones.rs`, copyza-cli, copyza-bench | B | — |
| copyza-core `planificador.rs` | D | B (solo la función de elección de acción, al principio); ganchos de F por D |
| copyza-core `ejecutor.rs`, `verificar.rs`, `hilo_diario.rs`, `sincronizador.rs` | A | — |
| copyza-core `contexto.rs` | A, luego D | A integra primero; D rebasa |
| copyza-core `coordinador.rs`, `mando.rs`, `cola_discos.rs` | D | ganchos de G y H, puestos por D |
| copyza-core `pruebas.rs` | A (puntos de fallo) y D (`BackendConLatencia`) | secciones separadas; A primero |
| copyza-core `escaner.rs` | E | — |
| copyza-core `evento.rs` | C (campos de disco) | A añade `cola_sincronizacion` (campo opcional, sección distinta) |
| copyza-core `orden.rs` / `ritmo.rs` / `limitador.rs` | F / G / H | — |
| copyza-io `dispositivo.rs`, funciones nuevas de `plataforma/*` para discos | C | — |
| copyza-io `backend.rs` (salvo el flujo), `metadatos.rs`, `sistema.rs`, `plataforma/unix.rs` y `linux.rs` (resto) | E | A añade `sincronizar_volumen` en `sistema.rs` y `plataforma/*` (método nuevo, sección propia) |
| copyza-io `flujo.rs`, `buffer.rs` | G | — |
| copyza-io `fisico.rs` / `prioridad.rs` | F / H | — |
| `.github/workflows/bench.yml`, `docs/benchmarks.md` | I | B añade filas al catálogo |

### 5.A Sincronización agrupada (§3.1)

Tareas: sincronizador con grupos por número, bytes y tiempo; `sincronizar_volumen` en los tres sistemas; `fsync` propio para ≥ 64 MiB y `sync_file_range` para 1-64 MiB; verificación tras el `syncfs`; `syncfs` en el hilo del diario en lugar del `fsync` por carpeta; alternativa por fichero si un `syncfs` pasa de 2 s; `Agrupada` por defecto; puntos de fallo nuevos; revisión de la reserva previa en ext4/XFS.

Criterios de aceptación:
- `pequenos` clonando en este portátil ≥ 11 400 ficheros/s (mínimo; meta 20 000 junto con E) y `mezcla` ≥ 6 900/s, frente a 764 y 941 hoy.
- Con `--estrategia flujo`, `pequenos` ≥ 8 400/s o, si no se llega, la medida del techo de este Btrfs que lo explique.
- Batería de integridad en verde, con `kill -9` y `PuntoDeFallo` en los dos puntos nuevos: lo anotado como hecho está entero; ningún nombre final con contenido distinto del origen.
- Test: con un `SistemaFicheros` que cuenta, una copia de 10 000 ficheros hace ≤ 10 sincronizaciones de volumen y ningún `fsync` por fichero < 64 MiB.
- `--sincronizacion fichero` reproduce el comportamiento de la Fase 1.

### 5.B Medir: estrategia, sincronización y CPU (§3.2)

Tareas: `--estrategia`, `--sincronizacion`, `--discreto`, `--orden-fisico` (estas dos se aceptan y se pasan; sin efecto hasta F y H); todas las opciones nuevas en `opciones.rs`; variantes del catálogo; CPU de los hijos en el JSON de copyza-bench.

Criterios: con `--estrategia flujo` sobre Btrfs ningún fichero se clona (evento `estrategia` con `accion: flujo`, y `filefrag -v` del destino sin extents compartidos); `copyza-bench run` muestra la CPU usr/sys por copia; `cargo test -p copyza-bench` y los tests de la CLI en verde; la tabla de §1 se repite con `copyza-sin-clonar`.

### 5.C Disco físico (§3.4)

Tareas: `DiscoFisico`, `ClaseDisco`, `SistemaFicheros::discos` en Linux, macOS y Windows; árboles de `/sys` de prueba; campos opcionales en `inicio`/`estrategia`; `copyza cp --detalle` muestra «NVMe (LUKS, Btrfs)».

Criterios: en este portátil, `/home` → un NVMe (Crucial CT1000P3PSSD8) a través de dm-0, planificador `kyber`; los árboles de prueba (HDD SATA, USB, LVM sobre RAID1, Btrfs con dos discos, loop, NFS) dan la clase y los discos esperados; en la CI de los tres sistemas la detección devuelve al menos un disco para el directorio temporal y nunca falla la copia si no puede detectar (clase `Desconocido`).

### 5.D Colas por disco físico (§3.5)

Tareas: clave de cola en los lotes; grupos de ejecutores por clave con paralelismo por clase; cerrojos entre procesos para HDD y USB con estado `en_cola`; `BackendConLatencia`; los ganchos de F (orden), G (bloque y ritmo) y H (prioridad).

Criterios: con dobles, dos orígenes en «discos» distintos se copian en paralelo (tiempo ≈ el máximo, no la suma) y dos en el mismo «HDD» en serie, sin más de 1 operación a la vez en ese disco; dos procesos `copyza cp` sobre el mismo «HDD» se encadenan (el segundo emite `estado en_cola`) y Ctrl+C en el que espera lo cancela limpio; en este portátil (todo NVMe) el rendimiento no empeora frente a A + E (±5 %).

### 5.E Camino rápido por fichero (§3.3)

Tareas: descriptores de carpeta y llamadas `*at`; metadatos por descriptor; escáner con `getdents64` + `statx`; menos `lstat` en el planificador cuando la carpeta es nueva (lo pide a D o lo hace en `escaner.rs` con una marca en la entrada); experimento io_uring/IoRing con la decisión documentada en `docs/investigacion/`.

Criterios: `pequenos` clonando ≥ 20 000/s aquí (con A); ≤ 12 llamadas al sistema por fichero clonado (`strace -c` en la CI); `codigo` ≥ 18 000/s; tests de rutas largas y no UTF-8 de la Fase 1 en verde; io_uring entra solo con ≥ 10 % de mejora medida en ext4 o XFS, y si no, queda la medida escrita.

### 5.F Orden físico en HDD (§3.7)

Tareas: `posicion_fisica` en los tres sistemas; ventana y orden en `orden.rs`; opción `orden_fisico` (auto = solo si el origen es HDD).

Criterios: en Btrfs (aquí) y en la CI devuelve posiciones crecientes para un fichero escrito en orden; en tmpfs devuelve `None` sin error; con `orden_fisico: Si` sobre SSD la copia es idéntica y no más de un 3 % más lenta; protocolo §4.3 caso 2 escrito y, si el usuario mide, ≥ 1,5× en `pequenos` desde HDD.

### 5.G Bloques, doble buffer y caída de velocidad (§3.6)

Tareas: doble buffer en `flujo.rs` con entrega en orden al observador; bloque por clase; detector en `ritmo.rs` con el aviso `caida_velocidad` y la bajada a 1 hilo en USB.

Criterios: tests de flujo de la Fase 1 (tamaños límite, huecos, cancelación, origen cambiado) en verde; `grandes` y `video` con `--estrategia flujo` ≥ `cp-sin-clonar` en el mismo disco (mediana de 5, por el ruido del QLC) y, hacia tmpfs, ≥ 90 % de `dd` leyendo; en una copia de ≥ 30 GiB incompresibles en este QLC el aviso sale una vez cuando la escritura cae y no sale en `mezcla`; test con un reloj y velocidades simuladas para el detector.

**Estado (paquete G, 2026-12-20).** Medido en este portátil con carga de 5 a 25 (otros agentes compilando) y el QLC casi siempre con la caché SLC agotada, así que las cifras en disco tienen rangos de 2-3×; las de tmpfs son estables.

- **Dónde se iba el tiempo** (`mezcla` y `grandes` con `--estrategia flujo`, tiempos sumados de los hilos medidos con una compilación instrumentada): la escritura domina (67 s-hilo en `mezcla`, el 70 % del flujo: espera a la escritura diferida del núcleo, o sea, al disco); la lectura del origen es una cuarta parte; el BLAKE3 de la copia, 3,6 s para 6,7 GB (1,9 GB/s por hilo). La relectura de verificación costaba casi tanto como la copia (32,7 s-hilo) porque leía **sin caché con bloques de 1 MiB**: sin lectura anticipada, cada petición espera al disco, y `dd iflag=direct` da aquí 0,3-0,6 GB/s con 1 MiB, 1 GB/s con 4 MiB, 1,7 GB/s con 8 MiB y 2,1 GB/s con 16 MiB. La CPU de usuario (8 s frente a 0,2 de cp) es el hash dos veces (copia y verificación); con `--verificar=ninguna` sigue en 4,5 s porque el ejecutor calcula la huella igualmente.
- **Hecho**: `flujo.rs` con lector adelantado desde 8 MiB (dos buffers; como mucho 4 lectores a la vez en el proceso, porque con 8 ficheros grandes en vuelo el hilo extra solo añadía CPU); relectura sin caché con bloques de 8 MiB (`BLOQUE_SIN_CACHE`) y el mismo lector adelantado; `tamano_bloque(clase)` y `PoolDeBuffers::para_clases` para D; `ritmo.rs` con `tamano_bloque` (el gancho de D en `BackendEnCola`), `DetectorRitmo`, `RitmoDestino` (en `Contexto`, un detector por tarea con la clase del destino; cada trozo de un fichero ≥ 8 MiB se registra desde `ObsCopia::trozo`, porque los `bytes_escritos` de las colas solo se cuentan al cerrar cada lote) y `Ritmo::muestrear` (coordinador): emite el aviso y, en USB, baja a 1 el paralelismo de los discos de destino.
- **Hacia tmpfs** (mediana de 4, intercaladas): `grandes` 4,47 s (main 5,02; cp 4,77; `dd` leyendo 2,1 s, el 47 %); `video` 3,58 s (main 3,41; cp 5,43; `dd` 3,7 s, el 103 %). En `grandes` manda el hash en serie del fichero de 2 GiB, dos veces (copia y verificación, ~1,1 s cada una en un solo núcleo): el 90 % de `dd` no se alcanza sin repartir BLAKE3 de un fichero entre hilos (`blake3` con Rayon o `hazmat` por subárboles, en copyza-hash).
- **En el mismo disco** (mediana de 5, intercaladas): `grandes` 16,3 s (main 13,2; cp 18,9) y `video` 20,4 s (main 29,0; cp 27,7): Copyza ≥ cp en los dos; `mezcla` 28,8 s (main 27,2; cp 26,2; flujo sin verificar 24,6), todo dentro del ruido.
- **Caída de velocidad**: copia de 30,4 GiB incompresibles (`video` a escala 6,2 más `pelicula.mkv`), contrastada con `/proc/diskstats` cada segundo. Tras 10 min de reposo del disco: el disco escribió a 877 MB/s los primeros 5 s y cayó a 250-300 MB/s y luego a 110-150 MB/s; el aviso salió **una vez**, a los 10,6 s («cayó de 1053 MB/s a 300 MB/s»), y la copia tardó 137 s. En una primera pasada con la caché SLC ya agotada por la generación del corpus (~100 MB/s casi todo el rato, con un tramo a 460-545 MB/s hacia el segundo 125) salió también una sola vez, a los 160 s, al acabarse ese tramo. En `mezcla` no sale.
- **Visto de paso**: en las copias de 30 GiB el aviso `sincronizacion_lenta` (paquete A) sale 11-12 veces por tarea, uno por grupo cuyo `syncfs` pasa de 2 s; quizá convenga emitirlo una sola vez.

**Estado (hash repartido, 2026-12-21, rama `fase2-hash`).** El BLAKE3 de un fichero grande se reparte entre hilos en copyza-hash (`reparto.rs`), en la copia y en la relectura de verificación, sin tocar la lectura única ni el orden del observador.

- **Cómo**: `HashEnFlujo::para_fichero(algoritmo, tamano)` (la usa `util::nuevo_hash` del motor, salvo con `--discreto`, porque los hilos del pool no llevan la prioridad baja). Con BLAKE3 y desde 64 MiB (`UMBRAL_REPARTO`), cada trozo de ≥ 512 KiB va a `blake3::Hasher::update_rayon` dentro de un pool de Rayon propio de 4 hilos (`copyza-hash-N`, creado la primera vez; con un núcleo o sin hilos, en serie). Límites de todo el proceso: como mucho 2 hashes usan el pool a la vez, y nadie reparte si hay más de 4 ficheros grandes hasheando (con 8 ficheros grandes en vuelo, el paralelismo entre ficheros ya ocupa los núcleos). Quien no reparte hashea en su hilo, como antes, sin esperar. El trozo se termina antes de volver al observador, así que el orden no cambia. Dependencia nueva: `rayon-core` 1.13 (con `crossbeam-deque` y `crossbeam-epoch`, todas MIT o Apache-2.0, admitidas en `deny.toml`) y la feature `rayon` de `blake3`.
- **Huella idéntica**: test en `reparto.rs` que compara con `blake3::hash` en serie para 0, 1, 1 KiB, 512 KiB ± 1, 1 MiB ± 1, 8 MiB ± 1 y 24 MiB + 12 345 (no múltiplo), con trozos de 1 MiB (copia), 8 MiB (relectura), entero y 777 KiB; y otro con 6 hashes a la vez (unos reparten y otros no).
- **Ajuste** (`grandes` hacia tmpfs, 3 rondas por variante): con 1, 2 o 3 plazas y 4 u 8 hilos sale igual (2,45-2,55 s); con 2 hilos, 2,9 s. A partir de ahí el hash ya no manda: lo que queda es la lectura del origen y la escritura en tmpfs. 8 hilos solo suben la CPU de usuario (de 4,1 a 6,3 s).
- **Hacia tmpfs** (`--estrategia flujo`, mediana de 5, intercalando main 66f5fc3 y la rama; `dd` en otra tanda de 5; carga 4-8 salvo `mezcla`, 9-19): `grandes` **2,46 s** (main 3,45: un 29 % menos; CPU de usuario 4,2 s frente a 3,6); `video` 2,05 s (main 2,25; usuario 6,7 frente a 6,4); `mezcla` 2,95 s (main 3,83, dentro del ruido; usuario 10,1 frente a 9,6). En `video` el reparto apenas entra (8 ficheros a la vez) y el tiempo no empeora; queda un 5 % más de CPU de usuario, de las veces en que hay 4 o menos hasheando.
- **Frente a `dd`**: `dd iflag=direct bs=16M` leyendo `grandes` a `/dev/null` tarda 1,46 s (mediana de 5); copiando a tmpfs, 5,3 s (la escritura de `dd` en tmpfs es lenta: 4,6 s de sistema). Copyza queda en el **57 %** de `dd` leyendo (antes 47 %) y al 215 % de `dd` copiando. El 90 % de `dd` leyendo no se alcanza: la copia sola, sin verificar y sin hash, ya tarda 1,78 s (medida aparte, 2 rondas con `dd` leyendo en 1,2-1,4 s: un 70-80 %), y la verificación relee los 4 GiB del destino. Llegar ahí pide quitar trabajo (p. ej., no releer lo que acaba de escribirse en tmpfs, o solapar la relectura con la copia del fichero siguiente), no más hilos de hash.
- **En el mismo disco** (mediana de 5, intercaladas, carga 6-42): `grandes` 27,4 s (main 18,3), `video` 24,2 s (main 21,7), `mezcla` 20,0 s (main 30,9). Los rangos van de 2× a 4× (QLC con la caché SLC agotada, `dd` copiando `grandes` entre 4,2 y 17,8 s): ni gana ni pierde de forma medible, como se esperaba (en disco manda la escritura).

**Estado (tmpfs frente a `dd`, 2026-12-21, rama `linux-verificacion`).** Medido con `grandes` hacia `/dev/shm`, `--estrategia flujo`, caché del origen vaciada con fadvise, 3-4 rondas intercaladas, carga 3-5; la máquina tenía 12-13 GiB de swap en uso y 2-6 GiB libres, así que tmpfs reservaba páginas con presión de memoria. `dd iflag=direct bs=16M` leyendo `grandes` tardó hoy 1,72-1,86 s (no 1,46 s): el 90 % pide ≤ 1,93 s.

- **Dónde se iba el tiempo** (eventos de progreso cada 100 ms): los primeros 0,6 s no se copiaba nada. Era la reserva previa: `fallocate` en tmpfs pone a cero cada página antes de que la copia la escriba (2 GiB, 1,1 s medidos aparte). **Arreglo**: en tmpfs y ramfs no se reserva, como en Btrfs (`plataforma/linux.rs`, `reservar`; test `en_tmpfs_no_reserva`). `grandes` con verificación pasa de 3,58-3,70 s a 3,27-3,33 s y sin verificar, de 2,87-3,07 s a 2,49-2,65 s.
- **El techo es la escritura en tmpfs**: copiar con `dd` los 2 GiB de `imagen-disco.img` (ya en caché) a `/dev/shm` tarda 1,53 s (1,4 GB/s), y con 2, 4 u 8 escritores en paralelo, 1,38-1,48 s: no escala. Leerlos del NVMe tarda 0,68 s (O_DIRECT) o 0,85-0,98 s (con caché). Escribir los 4,3 GB de `grandes` cuesta ya unos 2,1 s, más que el 90 % de `dd` leyendo; ni la copia sin verificar (2,5 s, el 67-70 % de `dd`) puede llegar en esta máquina.
- **Relectura solapada, probada y descartada**: para destinos que solo viven en memoria, un hilo releía y hasheaba el temporal por detrás de la escritura (sin pasar de lo ya escrito), y el verificador comparaba esa huella en lugar de releer al final. La verificación terminaba a la vez que la copia, pero la copia se frenaba lo mismo que se ahorraba (el fichero de 2 GiB acababa en 3,3 s en lugar de 2,5 s: los dos hilos compiten por la misma CPU y memoria): 3,39-3,73 s frente a 3,27-3,33 s. Como tocaba el camino de la verificación sin ganar nada, no se incluye.
- **Queda**: con verificación, el 53 % de `dd` leyendo (antes el 47-48 % ese mismo día); sin verificar, el 67-70 %. Lo que falta está en el hash de la copia, que va en serie con la escritura en el mismo hilo (el fichero de 2 GiB, solo, avanza a ~1 GB/s con hash y a ~2 GB/s sin él); solaparlos pide que el flujo escriba desde otro hilo. Conviene medirlo antes en una máquina con memoria holgada, donde tmpfs no sea el techo.

### 5.H Modo discreto (§3.8)

Tareas: `prioridad.rs` en los tres sistemas; `limitador.rs` para planificadores que ignoran la prioridad; `--discreto` de punta a punta.

Criterios: en este portátil (kyber), un lector que compite conserva ≥ 70 % de su velocidad con `--discreto` y la copia avanza; en la CI con `bfq` en un loop, lo mismo solo con la prioridad nativa; en Windows y macOS, test de que los hilos tienen la prioridad pedida (`GetThreadPriority`, `getiopolicy_np`).

**Estado (2026-12-21, rama `linux-verificacion`).** Medido con un lector `O_DIRECT` de bloques de 1 MiB sobre los 4 clips mayores de `video` (1,5 GB, caché vaciada), mientras Copyza copia `mezcla` con `--estrategia flujo --discreto`. El lector arranca cuando la copia lleva unos 3 s a toda velocidad, y se compara con su velocidad sola justo antes. Carga 3-9.

- **Lo que se veía**: el freno llegaba tarde (el limitador miraba cada 500 ms con media móvil) y, ya frenada la copia a 55-90 MB/s, el disco seguía escribiendo a 90-160 MB/s: la escritura diferida acumulada, la de los ficheros grandes al sincronizarlos y la de metadatos de los pequeños, que el freno no cobraba.
- **Cambios**: el limitador mira cada 200 ms; con competencia, cada fichero copiado paga además 64 KiB al freno por sus metadatos (`Uso::Metadatos`, que el límite fijo `--limite` no cobra); en modo discreto el ejecutor no se adelanta más de 64 MiB sin sincronizar al sincronizador (`ATRASO_DISCRETO`), y el flujo vacía el temporal por tramos de 8 MiB con `sync_file_range` mientras escribe (`Trabajo::escritura_suave`; no sustituye a la sincronización, solo la reparte). Tests: `discreto_no_se_adelanta_al_sincronizador_y_termina`, `escritura_suave_copia_igual`, la variante dispersa de `huecos_con_doble_buffer` y `los_metadatos_solo_pagan_con_competencia`.
- **Cifras** (4 rondas intercaladas, mismo lector): antes, el lector conservaba el 28-83 % (343-982 MB/s, frente a 1 180-1 220 solo) con el disco escribiendo a 60-254 MB/s; ahora, el 45-90 % (549-1 095 MB/s) con el disco a 32-146 MB/s. La mediana sube del ~55 % al ~61 %. En una tanda anterior: antes 32-49 % en las rondas en que el freno actuaba, ahora 47-80 %.
- **Por qué no llega al 70 % aquí**: con la copia **parada del todo** (`SIGSTOP` tras los 3 s iniciales, 0 MB/s escritos mientras lee), el lector se queda igualmente en 666-815 MB/s (55-69 %) en 2 de 3 rondas, y una vez su velocidad «sola» fue de 690 MB/s tras dos minutos sin escribir nada. El QLC, tras recibir ~1 GB en su caché SLC, la vuelca por dentro durante segundos o minutos y las lecturas lo pagan; `/proc/diskstats` no lo ve. Lo escrito antes de que el otro programa empiece no se puede frenar después: en este disco solo cumpliría el 70 % un modo discreto que escribiera despacio desde el principio, y eso es otro compromiso (más lento aunque nadie compita).
- **Queda**: medirlo con un disco que no sea QLC (o con un HDD, caso 5 del protocolo); decidir si `--discreto` debe arrancar ya frenado en discos QLC o USB.

### 5.I Comparativas y protocolo (§3.9, §4)

Tareas: `.github/workflows/bench.yml` (§4.2); el protocolo de §4.3 en `docs/benchmarks.md`; la tanda final en este portátil con todas las variantes (con TRIM activo si el usuario lo corrige); tabla de objetivos de §2 con su estado; JSON en `docs/benchmarks/`.

Criterios: el flujo de la CI corre en los tres sistemas y sube los JSON como artefactos; `docs/benchmarks.md` tiene la sección «Fase 2» con la tabla comparada con la línea base y con «Copyza al cerrar la Fase 1», y cada objetivo de §2 marcado; las casillas de la Fase 2 del plan se marcan solo con su medida.

**Estado (paquete I, 2026-12-21, rama `fase2-i`).** Flujo `.github/workflows/bench.yml` («Comparativas»): copyza-bench en Linux (ext4 del runner y loop con ext4, XFS, Btrfs, `ntfs3` y `ntfs-3g`), macOS (APFS del runner, `hdiutil` APFS y HFS+) y Windows (NTFS del runner y VHDX NTFS y ReFS), con los JSON y los binarios como artefactos; sin umbrales, solo falla si copyza-bench se rompe en el disco del runner. No incluye `strace -c` (está en `camino-por-fichero.yml`) ni la prueba del modo discreto con `bfq`. Tanda final en este portátil (dos tandas, carga mediana 11-14, sin TRIM), sección «Fase 2» y tabla de objetivos en [benchmarks](../benchmarks.md), y protocolo en [benchmarks/protocolo](../benchmarks/protocolo.md). Lo que salió de la CI y queda abierto: HFS+ falla con `ENOTTY`, Windows es 12-36× más lento que Robocopy con ficheros pequeños (comparación aún injusta: copyza-bench no vacía la caché en Windows; corregido en la rama `windows-pequenos`, ver §3.1), la relectura sin caché en macOS es muy cara con ficheros pequeños, y la verificación normal cuesta un 55 % en `pequenos` clonando aquí. ReFS clona.

**Estado (macOS: HFS+ y relectura sin caché, 2026-12-21, rama `macos-hfs`).** HFS+: SEEK_DATA/SEEK_HOLE dan ENOTTY (XNU los atiende con `FSIOC_FIOSEEKDATA`/`FIOSEEKHOLE`, que HFS+ no implementa); `regiones_datos` lo toma como «no sabe de huecos» y copia entero. HFS+ limita los nombres a 255 unidades UTF-16 del nombre descompuesto, no a 255 bytes: `ReglasNombres::nombre_en_utf16`. Relectura sin caché en macOS: se quitó el `F_FULLFSYNC` por fichero; queda `F_NOCACHE` + `msync(MS_SYNC | MS_INVALIDATE)`. **Garantía**: lo que se lee no cambia (vaciar la caché de escritura del disco no cambia lo que el disco devuelve) y la durabilidad la sigue dando el `F_FULLFSYNC` por grupo del sincronizador, antes de verificar (o el `fsync` completo de `--sincronizacion fichero`). En `copyza verify`, sobre ficheros que nadie ha sincronizado, ya no se fuerza el vaciado del disco antes de releer: la relectura sigue yendo al disco, pero puede servirla su caché de escritura (igual que `O_DIRECT` en Linux). Medida en la CI de comparativas (run 50758805143 frente al de referencia 50739861771, `pequenos` a escala 0,1): ninguna copia falla en HFS+; el flujo verificado frente al flujo sin verificar pasa de 2,9× a 1,3× en el APFS del runner, de 20× a 0,9× en una imagen APFS, y queda en 1,4× en HFS+; la verificación completa clonando en la imagen APFS, de 31,2 a 7,1 s. Con eso no hace falta saltarse `mmap`/`msync` en los ficheros pequeños (lo que queda es del orden del ruido de los runners, 20-30 %), y no se toca la garantía.
