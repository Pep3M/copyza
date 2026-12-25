# Arquitectura

## Pila

| Pieza | Elección | Motivo |
|---|---|---|
| Lenguaje | **Rust** (decidido) | Rendimiento nativo, seguridad de memoria, binario único, compila para los tres sistemas |
| E/S | **Pool de hilos con llamadas bloqueantes** (decidido) detrás de un trait de backend síncrono y por lotes | compio no ganó en ninguna medida y obligaba a escribir el motor en async; io_uring se midió en la Fase 2 y se descartó (menos del 5 % de mejora). Ver [06-spike-io](investigacion/06-spike-io.md) |
| Hash | **BLAKE3** por defecto; XXH3 para comparación rápida; SHA-256 para manifiestos compatibles | BLAKE3: más de 5 GB/s por núcleo y paralelizable |
| Compresión | **zstd** (niveles adaptativos + diccionarios entrenados) | El mejor equilibrio entre velocidad y ratio |
| Diario y historial | **redb** (decidido) | Solo Rust, transaccional y sin dependencias de C. Diario para reanudar tras cortes; historial con búsqueda en un fichero aparte ([diseno/fase3](diseno/fase3.md) §3.4) |
| Interfaz | **Slint** (decidido) | Arranque de ~180-200 ms frente a ~650 con Tauri 2, 55 MiB de PSS en reposo frente a 195, cinco veces menos CPU al actualizar y sin WebKitGTK. Licencia GPLv3. Ver [05-spike-interfaz](investigacion/05-spike-interfaz.md) y [diseno/fase3](diseno/fase3.md) |
| Red | SSH (agente por stdio) primero; **QUIC** (`quinn`) nativo después | QUIC: cifrado, varios flujos sin bloqueo en cabeza de cola, buen comportamiento en wifi |
| Descubrimiento LAN | mDNS (`mdns-sd`) + emparejamiento con clave fijada | Como LocalSend o Syncthing |

## Módulos (workspace de Cargo)

```
crates/
  copyza-core     motor: escaneo, plan, cola, ejecución, verificación, diario, informe
  copyza-io       backends por sistema: clonado, offload, E/S directa, detección de discos
  copyza-hash     hash en flujo (BLAKE3/XXH3/SHA-256), manifiestos
  copyza-opt      modelo de costes y bucle de control adaptativo
  copyza-net      agente remoto, protocolo, transportes (stdio/SSH, QUIC), empaquetado, zstd
  copyza-cli      binario `copyza`
  copyza-vista    estado de la interfaz sin Slint: eventos → instantáneas, límite de refresco, formato, textos y ajustes
  copyza-app      interfaz gráfica (Slint): ventana, bandeja, notificaciones, al terminar
  copyza-shell    integraciones con Explorador, Finder, Nautilus, Dolphin, Thunar…
  copyza-bench    corpus de pruebas y comparativas contra cp, rsync, robocopy, FastCopy, TeraCopy
```

El núcleo no sabe nada de la interfaz: emite **eventos** (progreso, decisión, conflicto, error) por un canal. La CLI y la GUI son dos consumidores del mismo flujo, así que todo lo que muestra la GUI también se puede pedir en JSON desde la CLI.

La GUI ejecuta las tareas en su propio proceso, sin servicio aparte: un hilo «puente» vacía los canales de eventos de todas las tareas y entrega al hilo de la interfaz como mucho una instantánea por tic (10 por segundo con la ventana visible, una con ella oculta). Las copias de varios procesos se coordinan con los cerrojos por disco del motor. Detalle en [diseno/fase3](diseno/fase3.md) §2.

## Flujo de una copia

```
Escáner ──▶ Planificador ──▶ Cola por disco físico ──▶ Ejecutor ──▶ Verificador ──▶ Informe
   │             │                                       │              │
   │             └─ estrategia por fichero               └─ lectura única: hash + escritura
   └─ empieza a emitir trabajo antes de terminar de listar
                       Diario (cada paso confirmado) ◀────────────────┘
```

### Estrategia por fichero (de mejor a peor)

1. **Mover en el mismo volumen** → `rename`.
2. **Clonar** (CoW) → coste cero.
3. **Offload** (server-side copy SMB/NFS, NVMe copy en el futuro).
4. **Copia en el kernel** (`copy_file_range`, `CopyFile2`, `fcopyfile`), cuando no hace falta hash propio o el sistema lo hace mejor.
5. **Flujo propio**: lectura → hash → escritura con E/S directa, buffers alineados y reserva previa del tamaño.

En los modos 1-3 la verificación se apoya en el sistema de ficheros: si es CoW con checksums propios (Btrfs, ZFS, ReFS con integridad), se comprueban metadatos y tamaño. Si el usuario fuerza la verificación completa, se hace igualmente.

### Cola por disco físico

Se agrupa por **dispositivo físico**, no por letra ni punto de montaje: varias particiones de un mismo HDD comparten cola.

- **HDD**: un solo flujo, bloques grandes (8-64 MB) y orden físico de lectura.
- **SSD SATA**: pocos flujos.
- **NVMe**: muchos (profundidad de cola de 32-128).
- **USB**: se mide; hay memorias "rápidas" que se hunden tras llenar su caché SLC.

## Detalle por plataforma

| Capacidad | Linux | macOS | Windows |
|---|---|---|---|
| Clonado | `ioctl(FICLONE)` (Btrfs, XFS, bcachefs, ZFS ≥2.2) | `clonefile` / `fcopyfile(COPYFILE_CLONE)` (APFS) | `FSCTL_DUPLICATE_EXTENTS_TO_FILE` (ReFS / Dev Drive) |
| Copia en el kernel | `copy_file_range` (y NFS/SMB server-side) | `fcopyfile` | `CopyFile2` (ODX, SMB3 server-side) |
| E/S asíncrona | io_uring (fallback a hilos) | Hilos + kqueue | IOCP; IoRing en Windows 11 |
| Sin caché | `O_DIRECT` | `F_NOCACHE` | `FILE_FLAG_NO_BUFFERING` |
| Reservar tamaño | `fallocate` | `F_PREALLOCATE` | `SetFileInformationByHandle(FileAllocationInfo)` |
| Orden físico | `FIEMAP` | (limitado; APFS casi siempre en SSD) | `FSCTL_GET_RETRIEVAL_POINTERS` |
| ¿HDD o SSD? | `/sys/block/*/queue/rotational` | IOKit (`Medium Type`) | `IOCTL_STORAGE_QUERY_PROPERTY` (`IncursSeekPenalty`) |
| Disco físico de un volumen | `/sys/dev/block`, holders y slaves (LVM, LUKS, md) | IOKit / `diskutil` | `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` |
| Metadatos extra | xattrs, ACL POSIX, capabilities | xattrs, resource forks, ACL, etiquetas Finder | ACL, ADS, atributos, rutas `\\?\` largas |
| Evitar la suspensión | logind inhibitor (D-Bus) | `IOPMAssertionCreateWithName` | `SetThreadExecutionState` |
| Integración | Nautilus, Dolphin, Thunar, Nemo (acciones), portal de ficheros | Finder Sync Extension / Servicios | Menú contextual + sustitución opcional del manejador de copia |

## Optimizador (copyza-opt)

- **Perfil inicial** según hardware y tipo de destino. Las copias cortas no esperan a medir.
- **Métricas** cada 250 ms: rendimiento por etapa, ocupación de los buffers entre etapas, RTT, CPU libre y estado de la batería.
- **Cuello de botella** = la etapa con la entrada llena y la salida vacía. Se le muestra al usuario en el nivel 2.
- **Palancas**: hilos de E/S, tamaño de bloque, nivel de zstd (o ninguno), tamaño de los paquetes de ficheros pequeños, número de flujos de red y uso de diccionario.
- **Control**: AIMD o bandit con histéresis. Cada decisión queda registrada con su motivo (nivel 3).
- Modelo completo en [04-optimizador-adaptativo](investigacion/04-optimizador-adaptativo.md).
- Lo hecho en la Fase 6 ([diseno/fase6](diseno/fase6.md)): control de una palanca cada vez con medida antes y después (se queda lo que mejora un 5 % y fuera del ruido; lo que no, se desactiva solo), hilos y bloque en el motor, nivel de zstd, paquete y flujos en el emisor de red, batería y ahorro, y un presupuesto común de búferes por proceso (en copyza-io). El diccionario de zstd y el temporal sin nombre se midieron y se descartaron.

## Protocolo de red (borrador)

1. Saludo: versión, capacidades y clave de emparejamiento.
2. El emisor envía el **manifiesto** (rutas, tamaños, fechas y, si los tiene en caché, hashes).
3. El receptor responde con lo que **ya tiene** (mismo hash → saltar; fichero parecido → delta).
4. Flujo de **paquetes**: los ficheros pequeños empaquetados y los grandes troceados. Cada trozo va con su hash, opcionalmente comprimido con zstd (nivel adaptativo y diccionario por lote).
5. El receptor escribe, verifica cada trozo y confirma. El diario de los dos lados permite reanudar por trozo.

## Fuera del alcance (de momento)

- Sincronización continua en segundo plano (eso es Syncthing).
- Backup versionado con retención (eso es restic o borg).
- Móviles.
