# Diseño de la Fase 1: motor local correcto

Documento de arquitectura de la Fase 1 ([PLAN](../PLAN.md) §3). Fija los contratos entre crates para que cinco paquetes de trabajo avancen en paralelo sin pisarse: **A** copyza-hash, **B** copyza-io, **C** copyza-core y, después, **D** copyza-cli y **E** pruebas de integridad.

El esqueleto compilable de las APIs ya está en `crates/copyza-hash`, `crates/copyza-io` y `crates/copyza-core`. Lo que falta devuelve una variante `NoImplementado` (nunca `todo!()`). La documentación de cada tipo en el código es parte del contrato; este documento explica el porqué y el cómo.

Decisiones de partida (ver [PLAN](../PLAN.md) §5 y [06-spike-io](../investigacion/06-spike-io.md)): pool de hilos con llamadas bloqueantes, sin async; trait de backend síncrono por lotes; lectura única con BLAKE3 en el hilo que lee; clonar siempre que se pueda; escribir en un temporal y renombrar al final; diario en redb; el núcleo solo emite eventos por un canal; los errores no detienen la copia; los idénticos por hash se saltan.

## 1. Crates y reglas de trabajo en paralelo

```
copyza-cli ──▶ copyza-core ──▶ copyza-io     (datos y sistema de ficheros; no sabe de hash ni de diario)
                    │
                    └───────▶ copyza-hash   (bytes → huellas, manifiestos; no sabe de ficheros copiados)
```

- **copyza-io y copyza-hash no dependen de nadie** del workspace. copyza-io entrega bytes a un `Observador`; quien hace el hash es copyza-core. Así A y B no se esperan.
- **copyza-core solo ve traits** de copyza-io (`Backend`, `SistemaFicheros`) como `Arc<dyn …>`. C puede avanzar con sus propios dobles de prueba en `copyza_core::pruebas` (feature `pruebas`) mientras B termina la implementación nativa.
- **Dependencias**: todas las externas de la Fase 1 ya están en `[workspace.dependencies]` y en `Cargo.lock`. No se añaden otras sin coordinarlo (choques en `Cargo.lock` entre worktrees). Excepción prevista: D añade `clap = { version = "4.6.10", features = ["derive"] }` a `[workspace.dependencies]` y `clap`/`serde_json` a copyza-cli (clap ya está en el lock por copyza-bench, con la misma versión). E añade `tempfile`/`proptest` como dev-dependencias donde las use (ya están en el lock).
- **Propiedad de ficheros**: cada paquete solo edita su crate. Un cambio en un tipo público de otro crate (firma, variante, campo) se pide al dueño y se anota en este documento. Añadir una variante a un enum `#[non_exhaustive]` o un método nuevo no rompe a nadie y se puede hacer sin esperar.
- MSRV 1.94, edición 2024, `// SPDX-License-Identifier: GPL-3.0-or-later` en cada `.rs`, identificadores y mensajes en español. Sin `unsafe` salvo en copyza-io (FFI), siempre con un comentario `// SAFETY:`.

## 2. Arquitectura del motor

### 2.1 Etapas, hilos y canales

```
          entradas (≤ 65 536)        lotes (≤ 4·N)             escritos (≤ 2·M)
Escáner ───────────────────▶ Planificador ──────────▶ Ejecutores ×N ──────────▶ Verificadores ×M
 (1 hilo)                     (1 hilo)      ▲          (pool, backend)            (lectura sin caché,
   │                            │           │ reintentos (sin límite,             metadatos, renombrado)
   │                            │           └─ con plazo; pocos)                      │
   │                            │ carpetas, enlaces, renombrados, saltos               │ registros (≤ 8 192)
   │                            └──────────────────────────────────────────────────▶ Diario (1 hilo)
   │                                                                                  │ grupo cada 50 ms o 256
   └──── contadores atómicos ───▶ Coordinador (1 hilo): progreso cada 100 ms, estado, informe, `fin`
                                         │
                                         └──▶ canal de eventos (≤ 1 024) ──▶ CLI / GUI
```

| Hilo | Cuántos | Hace | Llama a |
|---|---|---|---|
| Coordinador | 1 | Valida la petición, crea el diario, lanza el resto, muestrea contadores y emite `progreso`, recoge el final y emite `fin`. Es el hilo de `Tarea`. | todos los demás (spawn/join) |
| Escáner | 1 | Recorre los orígenes en profundidad con `SistemaFicheros::listar` (un `lstat` por entrada) y emite `Entrada { indice_origen, relativa, estado }` en cuanto las ve. Emite `escaneo` cada ~250 ms. | `SistemaFicheros` |
| Planificador | 1 | Por entrada: ruta de destino, comprobaciones previas por fichero (§6.2), `lstat` del destino, política de conflictos (§6.1), consulta del diario al reanudar, elección de `Accion` y agrupación en lotes. Crea carpetas, enlaces y hace los renombrados de mover en el mismo volumen él mismo (son una llamada). | `SistemaFicheros`, `Backend::capacidades`, `Diario::fichero` |
| Ejecutores | N (8 por defecto) | Toman un lote, crean su observador (hash, progreso, pausa) y llaman a `Backend::copiar_lote`. Los conflictos con `Comparar` se resuelven aquí con `Backend::leer_lote` (origen y destino). | `Backend` |
| Verificadores | M (N/2, mínimo 1) | Para cada fichero escrito: relectura sin caché (`Backend::leer_lote`), comparación de huellas, metadatos, renombrado del temporal al nombre final. | `Backend`, `SistemaFicheros` |
| Diario | 1 | Único escritor de redb. Agrupa registros, hace `fsync` de las carpetas afectadas, confirma con durabilidad inmediata y, si se mueve entre volúmenes, borra los orígenes ya confirmados. | `Diario`, `SistemaFicheros` |

Los canales son `crossbeam-channel` (hace falta MPMC para el pool y `select!` para mezclar la cola con los reintentos; `std::sync::mpsc` no lo da).

### 2.2 Contrapresión

Todos los canales están acotados salvo el de reintentos (son pocos y si se acotara podría haber un interbloqueo: los ejecutores serían a la vez productores y consumidores).

- Si el disco de destino es el cuello, los verificadores y ejecutores se llenan, el planificador se bloquea al enviar y el escáner se bloquea con 65 536 entradas por delante. Memoria acotada: ~10 MB de entradas + `N` buffers de 1 MiB + `M` buffers de verificación.
- El escáner suele ir muy por delante (0,47 s frente a 12 s en `pequenos`), así que con menos de 65 536 ficheros el total se conoce enseguida. Si se bloquea, `progreso.total_definitivo` sigue en `false` y el tiempo restante se omite («calculando…»).
- **Eventos**: los discretos (`error`, `conflicto_*`, `fin`…) se envían con bloqueo; quien consume tiene que vaciar el canal. `progreso` se envía con `try_send` y se descarta si el canal está lleno: el siguiente lo sustituye.
- **Diario**: si el disco del diario va lento, los verificadores se bloquean al enviar registros. Nunca se pierde un registro.

### 2.3 Lotes

- Ficheros < 1 MiB: lotes de hasta 32 ficheros o 8 MiB.
- Ficheros ≥ 1 MiB: de uno en uno (un hilo por fichero; varios grandes en paralelo).
- En la Fase 1 hay **una sola cola**. La cola por disco físico (encadenar en el mismo disco, paralelizar entre discos) es de la Fase 2; la clave de cola se añadirá al lote sin cambiar el trait.
- Dentro de un fichero grande se lee, se hashea y se escribe en serie con un buffer de 1 MiB. El doble buffer (leer el trozo i+1 mientras se escribe el i) queda para la Fase 2.

### 2.4 Elección de acción (planificador)

Para cada fichero, en este orden:

1. Mover en el mismo volumen (`IdVolumen` igual) → `Renombrar` (motivo `mismo_volumen`).
2. Mismo volumen y `capacidades.clonar` ≠ `No` → `Clonar` (`clonado_disponible`). Si el backend degrada a flujo, el resultado lo dice (`Via::Flujo`) y el planificador recuerda «no clona» para esa pareja de volúmenes (evento `estrategia` con `clonado_no_soportado`).
3. `Verificacion::Ninguna` y `capacidades.en_nucleo` ≠ `No` → `EnNucleo` (`sin_verificacion`).
4. Si no → `Flujo { directo: false }` (`hace_falta_hash` o `volumenes_distintos`). O_DIRECT en la escritura fue más lento en el spike: no se usa en la Fase 1.

## 3. Ciclo de vida de un fichero

### 3.1 Flujo propio (el caso general)

| # | Paso | Quién | Si falla |
|---|---|---|---|
| 1 | Escaneado: `lstat` del origen (tamaño, fecha, volumen). | Escáner | `error` (`escaneo`), sigue |
| 2 | Planificado: destino final, comprobaciones previas, conflicto, acción. Si el diario dice `hecho` o `saltado`, se salta sin más. | Planificador | `error` (`plan`), sigue |
| 3 | Temporal `.copyza-<tarea>-<xxh3(clave)>.tmp` en la carpeta del destino final. Se crea con `O_CREAT\|O_TRUNC` (es de la tarea: si existe, es un resto de un corte). | Backend | borra temporal, `error`/reintento |
| 4 | Lectura única: cada trozo leído va al observador (BLAKE3 + progreso + pausa) **antes** de escribirse y de reutilizar el buffer. Los huecos de ficheros dispersos van como `hueco` (ceros en el hash). Se comprueba al final que el tamaño y la fecha del origen no cambiaron (`fstat`). | Backend + observador | `origen_cambiado` (reintentable) |
| 5 | `fsync` del temporal. | Backend | `dispositivo`, reintento |
| 6 | Verificación: relectura del temporal **sin caché** (§10), hash y comparación con la huella del origen. | Verificador | `verificacion_fallida`: borra temporal, reintenta la copia entera una vez |
| 7 | Metadatos: permisos, xattrs, ACL, ADS y, al final, fechas. Sobre el temporal. | Verificador | aviso `metadatos_parciales`, sigue |
| 8 | Renombrado del temporal al nombre final (`Reemplazo::No`, o `Si` si la política es reemplazar). | Verificador | `ya_existe` → vuelve a pasar por conflictos |
| 9 | `fsync` de la carpeta (agrupado en el hilo del diario). | Diario | error de la tarea si no se puede |
| 10 | Diario: `Fichero { estado: Hecho { huella… } }` confirmado. | Diario | error de la tarea (no se puede garantizar la reanudación) |
| 11 | Solo al mover entre volúmenes: borrar el origen y anotar `origen_borrado`. | Diario | `error` (`borrado_origen`); el destino ya está bien |

Invariantes:

- **Un nombre final solo aparece por un renombrado atómico** de un temporal completo, sincronizado y (si toca) verificado. Nunca hay un fichero a medias con el nombre bueno.
- **El origen solo se borra** después de que el diario confirme el destino (paso 10 antes que 11).
- Los metadatos se aplican **antes** del renombrado, para que el nombre final no aparezca nunca con permisos o fechas provisionales; las fechas, al final de los metadatos, porque cualquier escritura posterior las cambiaría.
- Verificar antes de renombrar alarga la vida del temporal, pero los verificadores siguen de cerca a los ejecutores (canal ≤ 2·M), así que en un corte quedan pocos temporales.

### 3.2 Otras acciones

- **Clonar**: pasos 3 (clonado al temporal; en macOS `clonefile` exige que el destino no exista y el backend lo borra antes), 5 (`fsync` de metadatos), 7, 8, 9, 10. Sin relectura con `Verificacion::Normal` (el sistema de ficheros comparte los mismos bloques); con `Completa`, se releen origen y destino sin caché y se comparan.
- **En el núcleo**: como el flujo pero sin observador de datos ni verificación (solo con `Verificacion::Ninguna`). Se comprueba el tamaño.
- **Renombrar** (mover en el mismo volumen): `renombrar(origen, final, Reemplazo::No)`, `fsync` de las dos carpetas, diario `hecho`. Sin temporal.
- **Huellas sin flujo propio**: los clonados (sin `Completa`), las copias en el núcleo y los renombrados no leen datos, así que no tienen huella y `fichero_terminado` sale sin ella. Con `Opciones::calcular_huellas` (la pide la CLI con `--manifiesto`) el motor la calcula leyendo el destino ya escrito, con caché: el verificador para clonados y núcleo, el planificador para los renombrados (un movimiento en el mismo volumen deja de ser instantáneo). Va en el evento y en el diario. Si la lectura de un renombrado falla, el fichero sigue bien movido y sale sin huella.
- **Carpetas**: se crean con el nombre final al planificarlas (anotadas como `CarpetaCreada`). Sus metadatos (fechas sobre todo) se aplican **al final**, en orden inverso de profundidad, porque crear ficheros dentro cambia la fecha de la carpeta. Al mover entre volúmenes, las carpetas de origen se borran al final si quedan vacías.
- **Enlaces simbólicos**: se leen y se crean con el mismo objetivo (sin reescribirlo) en el temporal y se renombran; las fechas con `AT_SYMLINK_NOFOLLOW`. Con `Enlaces::Seguir` se copian como lo que apuntan, con detección de bucles por `(volumen, id_fichero)`.
- **Especiales** (FIFO, socket, dispositivo): se saltan con un aviso.
- **Enlaces duros**: en la Fase 1 se copian como ficheros independientes.

## 4. Diario

### 4.1 Fichero y formato

Un fichero redb por tarea: `<carpeta_diarios>/<id_tarea>.redb`, con la carpeta de `carpeta_diarios_por_defecto()` (Linux `$XDG_STATE_HOME/copyza/diarios`, macOS `~/Library/Application Support/Copyza/diarios`, Windows `%LOCALAPPDATA%\Copyza\diarios`). Un fichero por tarea simplifica borrar, listar y que dos tareas no se bloqueen entre sí (redb admite una transacción de escritura a la vez).

| Tabla | Clave | Valor |
|---|---|---|
| `meta` | `&str` | `version` (u32 LE, = `VERSION_DIARIO` = 1), `id_tarea` (8 bytes), `peticion` (JSON: operación, orígenes y destino como `RutaEvento`, opciones), `estado` (JSON de `EstadoTarea`), `escaneo_completo` (1 byte), `creado_ms`/`actualizado_ms` (i64 LE) |
| `ficheros` | `ClaveRuta` | JSON de `EstadoFichero` (`hecho`, `saltado`, `fallido`) |
| `carpetas` | `ClaveRuta` | `u8`: 1 creada, 2 metadatos aplicados, 3 origen borrado |
| `errores` | `u64` secuencial | JSON de `ErrorCopia` |
| `decisiones` | `ClaveRuta` o vacía (= para todos) | JSON de `Decision` |

`ClaveRuta` = índice del origen (u16 BE) + ruta relativa en bytes nativos (Unix: bytes del `OsStr`; Windows: UTF-16 BE) con `/` entre componentes. Es estable entre ejecuciones y no depende de UTF-8.

Un fichero **sin registro está pendiente**. No se anotan los pasos intermedios (planificado, escrito, verificado): no hacen falta para reanudar (§4.3) y cada anotación cuesta una escritura en disco.

### 4.2 Escritura

- Un solo hilo escribe. Agrupa los registros que lleguen durante 50 ms o hasta 256, hace `sincronizar_carpeta` de las carpetas de destino afectadas (una vez por carpeta y grupo) y confirma una transacción con `Durability::Immediate`. Solo entonces los ficheros cuentan como hechos y, al mover entre volúmenes, se borran sus orígenes; el siguiente grupo anota `origen_borrado`.
- Cambios de estado (`pausada`, `cancelada`, `terminada`…) se confirman al momento.
- Al terminar sin errores, el diario se borra. Con errores, se queda con estado `terminada` (para `copyza report` en el futuro) y no se lista como pendiente. `en_curso`, `pausada`, `sin_espacio`, `esperando_decisiones` y `cancelada` son reanudables.

### 4.3 Reanudación (tras `kill -9`, cuelgue o corte de corriente)

`Motor::reanudar(diario)` lee la petición guardada y **vuelve a escanear** el origen entero (es barato frente a copiar y evita depender de un plan a medias). Para cada entrada:

| Diario | Destino final | Qué se hace |
|---|---|---|
| `hecho` | existe con el tamaño anotado | Nada. Si es mover y falta `origen_borrado`, se borra el origen y se anota. |
| `hecho` | falta o tamaño distinto | Se rehace (alguien lo tocó) con aviso. |
| `saltado` | — | Nada. |
| sin registro o `fallido` | no existe | Se copia de cero (el temporal, si quedó, se sobrescribe: el nombre es determinista). |
| sin registro | existe | Pudo ser nuestro (renombrado sin confirmar) o ajeno. Se trata como un conflicto con **saltar idénticos siempre activo**: si es idéntico por hash, se anota `hecho` (aviso `reanudacion_comparada`); si no, se aplica la política original. |
| — (mover en el mismo volumen) | origen falta y destino existe | Se anota `hecho` (el renombrado ocurrió). |
| — (mover) | origen falta y destino no | `error` `no_existe`. **Nunca se borra nada** en este caso. |
| — (mover) | falta la **raíz** del origen | Si todo lo anotado de ese origen está `hecho` y cada fichero y carpeta anotados están en el destino (con su tamaño), el origen ya se movió entero (corte entre el borrado de las carpetas de origen y el cierre del diario): no se escanea y la tarea termina. Si no, `ErrorMotor::OrigenNoExiste`. |

Además: los temporales `.copyza-<esta tarea>-*.tmp` que queden en carpetas de destino tocadas se borran al final de la tarea reanudada; las decisiones de conflictos guardadas se reaplican sin preguntar.

Qué es idempotente: crear carpetas (si existe, bien), escribir el temporal (se trunca), renombrar con comparación previa, borrar un origen ya borrado (no existe = hecho), aplicar metadatos. Qué se rehace: cualquier fichero no anotado como hecho, entero (reanudar a mitad de un fichero enorme queda para más adelante: exige guardar el estado del hash por subárboles de BLAKE3).

Corte de corriente: redb es transaccional con sumas de control (una confirmación es todo o nada). Con `fsync` del temporal antes del renombrado y `fsync` de la carpeta antes de anotar, lo anotado como hecho está en el disco. Lo no anotado se compara o se rehace. El riesgo restante es un disco que miente sobre su caché de escritura; eso no lo arregla ningún copiador.

## 5. Errores

### 5.1 Modelo

Dos niveles:

- **`ErrorMotor`**: la tarea no puede empezar o seguir (petición inválida, destino dentro del origen, diario ilegible o de una versión mayor, error de redb, pánico de un hilo). Lo devuelve `Motor::iniciar` o `Tarea::esperar`, y la tarea acaba con `fin` y resultado `fallida`.
- **`ErrorCopia`**: un fichero. Nunca detiene la copia. Lleva `ruta` (origen), `destino`, `etapa`, `tipo` (`TipoError`), `operacion` (de copyza-io), `causa` (mensaje del sistema), `codigo_so` (`errno`/`GetLastError`), `sugerencia` (código estable + texto en español), `reintentable` e `intentos`. Se emite (`error`), se anota en el diario y va al informe.

copyza-io devuelve `ErrorIo` (operación + ruta + `io::Error`) y su `clase()` lo reduce a `ClaseError`, independiente del sistema. copyza-core lo traduce con `ErrorCopia::desde_io`.

### 5.2 Clases por sistema

`ErrorIo::clase()` mira ahora solo `io::ErrorKind`; B la completa con `raw_os_error` para lo que `ErrorKind` no distingue:

| Clase | Linux / macOS | Windows |
|---|---|---|
| `no_existe` | ENOENT, ENOTDIR | ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND |
| `sin_permiso` | EACCES, EPERM, EROFS | ERROR_ACCESS_DENIED, ERROR_WRITE_PROTECT |
| `sin_espacio` | ENOSPC | ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL |
| `cuota_excedida` | EDQUOT | ERROR_DISK_QUOTA_EXCEEDED |
| `en_uso` | EBUSY, ETXTBSY | ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION |
| `dispositivo` | EIO, ENXIO, EBADMSG (Btrfs: checksum) | ERROR_CRC, ERROR_IO_DEVICE, ERROR_DEVICE_NOT_CONNECTED |
| `red` | ESTALE, ETIMEDOUT, ECONNRESET, EHOSTDOWN | ERROR_NETNAME_DELETED, ERROR_UNEXP_NET_ERR, ERROR_SEM_TIMEOUT |
| `demasiado_grande` | EFBIG | ERROR_FILE_TOO_LARGE |
| `nombre_invalido` | ENAMETOOLONG, EILSEQ | ERROR_INVALID_NAME, ERROR_FILENAME_EXCED_RANGE |
| `no_soportado` | EOPNOTSUPP, ENOTSUP, EXDEV, ENOSYS; EINVAL solo en clonado/núcleo | ERROR_NOT_SUPPORTED, ERROR_INVALID_FUNCTION en FSCTL |
| `ya_existe` | EEXIST | ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS |

### 5.3 Reintentos

`TipoError::reintentable()`: `en_uso`, `dispositivo`, `red`, `origen_cambiado`, `verificacion_fallida`. Política por defecto: 3 intentos con esperas de 500 ms, 2 s y 8 s (`PoliticaReintentos`). El ejecutor no espera bloqueado: manda el trabajo al canal de reintentos con su plazo y sigue; los ejecutores miran ese canal con prioridad (`select!`) cuando vence un plazo. Cada reintento emite `reintento`; al agotarlos, `error` y `fallido` en el diario (se vuelve a intentar al reanudar).

### 5.4 Disco lleno

`sin_espacio` y `cuota_excedida` no son errores del fichero: `TipoError::pausa_la_tarea()`. El motor borra el temporal, devuelve el trabajo a la cola, pasa a `sin_espacio`, emite `espacio_insuficiente` y espera a `Mando::reanudar` (o `cancelar`). Al reanudar vuelve a mirar el espacio libre.

### 5.5 Avisos

No son errores: `metadatos_parciales` (fallo en `InformeMetadatos`), `verificacion_con_cache` (el destino no admite lectura sin caché), `espacio_justo`, `entrada_especial_saltada`, `reanudacion_comparada`. Cuentan en `Informe::avisos`.

## 6. Conflictos y comprobaciones previas

### 6.1 Conflictos

Hay conflicto si el destino final existe (`lstat`). Política (`PoliticaConflictos`):

1. Si `saltar_identicos` (por defecto sí) y el tamaño coincide: acción `Comparar`. Un ejecutor lee origen y destino a la vez por trozos (`leer_lote` de los dos, con caché: es una comparación, no una verificación) con BLAKE3 y se detiene en cuanto un trozo difiere byte a byte. Idénticos → `saltar_identico` (con la huella, que va en `conflicto_resuelto`, en el diario y en el manifiesto). Si el tamaño ya difiere, no se lee nada.
2. Si no son idénticos, `si_difieren`:
   - `saltar` (por defecto en el núcleo y en la CLI): no se toca → `saltar_existente`.
   - `reemplazar`: copia normal y renombrado con `Reemplazo::Si` (atómico: el destino viejo existe hasta el último instante).
   - `reemplazar_si_mas_nuevo`: como reemplazar si `modificado` del origen es posterior; si no, saltar.
   - `conservar_ambos`: nombre libre `foto (1).jpg`, `foto (2).jpg`… (`nombre_alternativo`). Antes de elegir número se comparan los candidatos existentes con el origen: si uno es idéntico (resto de un corte), se toma como hecho y no se crea otro: `conflicto_resuelto` con `identicos: true`, su huella y `nombre_final` (el candidato).
   - `preguntar`: se aparca, se emite `conflicto_pendiente` y la copia sigue con lo demás. Cuando no queda otra cosa, la tarea pasa a `esperando_decisiones`. Cada `Mando::decidir` emite `conflicto_decidido`; con `para_todos`, se aplica a los demás y se guarda en el diario. Cancelar con pendientes los deja sin copiar.
3. Tipos distintos (fichero sobre carpeta o al revés): `error` `ya_existe`, nunca se reemplaza una carpeta.

### 6.2 Comprobaciones previas

Antes de lanzar hilos (error de la tarea, `ErrorMotor`):

- Los orígenes existen; el destino no está dentro de un origen (comparando rutas canónicas); origen y destino no son el mismo fichero; con `Destino::Ruta`, un solo origen.
- La carpeta de destino existe o se puede crear; el volumen no está en solo lectura.

En flujo, por fichero, en el planificador (error del fichero, la copia sigue):

- Nombre válido en el destino (`validar_nombre` con `InfoVolumen::reglas`: caracteres de Windows, nombres reservados, punto o espacio final, longitud, Unicode) y longitud de ruta (`validar_ruta`).
- Colisiones por mayúsculas si el destino no las distingue: el planificador guarda por carpeta de destino un conjunto de `clave_sin_mayusculas`; el segundo nombre que choca es `colision_mayusculas`.
- Tamaño ≥ `max_fichero` del destino (4 GiB − 1 en FAT32) → `demasiado_grande`.
- AppleDouble (`ReglasNombres::appledouble`: macOS hacia un volumen sin xattrs nativos, como FAT o exFAT). macOS guarda los xattrs de «N» en «._N», y al renombrar algo a «N» (o al crear la carpeta «N») sustituye o borra «._N». Por eso, un «._N» del origen da `nombre_invalido` (motivo `apple_double`) si «N» está en el origen o en el destino, y «N» da `ya_existe` si en el destino ya hay un «._N» sin su «N». Así, el «._N» del usuario se queda donde estaba.

Espacio libre: el planificador lleva la suma de bytes que hay que escribir (los clonados y renombrados no cuentan). Si supera `libre` del destino, emite `aviso espacio_justo` una vez, pero **no** se para: Btrfs con compresión, deduplicación y clonados hacen que la cifra sea una cota superior. Lo que pausa es el ENOSPC real (§5.4). Con `simular`, la vista previa sí informa del déficit.

`Opciones::simular` hace solo escaneo y planificación (sin diario ni escritura): emite `plan` por fichero y un `fin` con lo que pasaría. Es la base de la vista previa de la Fase 3.

### 6.3 Enlaces en el destino y el origen visto desde el destino

Un enlace simbólico (o una unión de Windows) donde va una carpeta haría que el motor escribiera **a través** de él: en una carpeta ajena o, si apunta al origen, en el propio origen, que al mover se compararía consigo mismo («idéntico») y se borraría. Reglas:

- **Carpeta que no se puede crear o que no es una carpeta de verdad** (un enlace, un fichero, una carpeta del propio origen por `(volumen, id)`): `error` `ya_existe` (o el de E/S) de la carpeta y **todo su subárbol se omite**: cada fichero y enlace de dentro sale como `error` (`plan`, `ya_existe`) y queda `fallido` en el diario; nada se escribe dentro ni, al mover, se borra su origen. El escáner va en preorden, así que basta con mirar la carpeta madre de cada entrada.
- **Nunca a través de un enlace intermedio**: antes de crear una carpeta, de escribir un temporal, de renombrarlo y de borrar un origen se comprueba con `lstat` (en Windows, abriendo con `FILE_FLAG_OPEN_REPARSE_POINT`) que cada componente entre la carpeta de destino (o la madre de la raíz del origen) y la carpeta donde se actúa es una carpeta de verdad. Lo de encima de esa base no se mira (`/home` → `/var/home` es legítimo). `crear_carpeta` no acepta un enlace a carpeta como «ya existe», y el temporal se crea quitando antes un enlace con su nombre y con `O_NOFOLLOW` (`FILE_FLAG_OPEN_REPARSE_POINT` en Windows).
- **Nunca se borra un origen que sea su propio destino**: al mover, justo antes de borrar el origen se comprueba que el destino confirmado existe, que es del mismo tipo y que **no es el mismo fichero** (mismo volumen e identificador: un enlace duro o el origen visto por un enlace). Si no, `error` (`borrado_origen`) y el origen se queda.
- Copiar una carpeta dentro de sí misma (`cp a a/b`, también si el destino llega a `a` por un enlace) se rechaza en las comprobaciones previas (§6.2, rutas canónicas).

## 7. Eventos

### 7.1 Formato

Un JSON por línea (`Evento::a_json`), con sobre fijo y el contenido aplanado:

```json
{"v":1,"seq":0,"ms":0,"tipo":"inicio","id_tarea":"9f2c4e1a0b7d3355","operacion":"copiar","origenes":["/home/ana/Fotos"],"destino":"/media/usb","reanudada":false,"backend":"bloqueante","hilos":8,"diario":"/home/ana/.local/state/copyza/diarios/9f2c4e1a0b7d3355.redb"}
{"v":1,"seq":1,"ms":12,"tipo":"estrategia","accion":"flujo","motivo":"volumenes_distintos","texto":"Volúmenes distintos: se copian los datos."}
{"v":1,"seq":7,"ms":700,"tipo":"progreso","fase":"copiando","bytes_hechos":524288000,"bytes_total":14000000000,"ficheros_hechos":812,"ficheros_total":3200,"total_definitivo":true,"bytes_verificados":480000000,"velocidad":740000000,"restante_s":18,"fichero_actual":"/home/ana/Fotos/2025/IMG_0042.jpg","errores":0,"conflictos_pendientes":0,"motor":{"cola_escaneo":0,"cola_ejecucion":32,"cola_verificacion":3,"cola_diario":12,"ejecutores_activos":8,"ejecutores":8,"verificadores_activos":4,"verificadores":4}}
{"v":1,"seq":9,"ms":950,"tipo":"error","error":{"ruta":"/home/ana/Fotos/con:dos.jpg","destino":"/media/usb/Fotos/con:dos.jpg","etapa":"plan","tipo":"nombre_invalido","motivo_nombre":"caracter_prohibido","causa":"nombre no válido en el destino …","sugerencia":{"codigo":"renombrar_origen","texto":"Renombra el fichero en el origen con un nombre válido en el destino."},"reintentable":false,"intentos":1}}
{"v":1,"seq":42,"ms":19000,"tipo":"fin","id_tarea":"9f2c4e1a0b7d3355","resultado":"completada","estado":"terminada",…}
```

Los eventos que llevan un `ErrorCopia` (`error`, `reintento`) lo anidan en un campo `error`, porque `ErrorCopia` tiene su propio `tipo` y chocaría con la etiqueta del evento.

Reglas:

- `v` = `VERSION_EVENTOS` (1). Añadir campos opcionales o tipos nuevos no la cambia: los consumidores **ignoran** campos y tipos desconocidos. Quitar, renombrar o cambiar el tipo o el significado de un campo la sube.
- Claves en `snake_case`, en español y sin tildes. Bytes como enteros, tiempos en ms, velocidades en bytes/s, fechas absolutas en ms desde 1970 UTC.
- Rutas como cadena si son Unicode; si no, `{"no_utf8":"<hex>"}` (`RutaEvento`).
- `seq` no tiene huecos salvo los `progreso` descartados. El primero es siempre `inicio` y el último `fin`; tras `fin` el canal se cierra.
- Huellas como `"blake3:<hex>"`.
- Todo fichero que acaba en el destino emite su huella cuando se conoce: `fichero_terminado.huella` (copiados; clonados, núcleo y renombrados solo con `Completa` en clonados o con `calcular_huellas`, §3.2) y `conflicto_resuelto.huella` (idénticos). Los campos `huella` y `nombre_final` de `conflicto_resuelto` se añadieron como opcionales sin subir `v`.
- `resultado` `completada_con_errores` cubre errores **y** saltados por conflicto; se distinguen con `errores` (vacío = solo saltados) y `acciones.saltados_existentes`. Separarlo en otro valor cambiaría el significado del existente y obligaría a subir `v`.

### 7.2 Catálogo

| `tipo` | Cuándo | Nivel de la interfaz |
|---|---|---|
| `inicio` | Siempre, el primero | 0 |
| `escaneo` | Cada ~250 ms mientras se lista y al terminar | 1 |
| `estrategia` | Primera decisión por pareja de volúmenes y cuando cambia | 2 |
| `plan` | Por fichero, solo con `eventos_por_fichero` o `simular` | 3 / vista previa |
| `progreso` | Cada `intervalo_progreso_ms` (100) | 0-3 (cada nivel usa más campos) |
| `fichero_terminado` | Por fichero, solo con `eventos_por_fichero` (manifiestos, `--json --detalle`) | 3 |
| `conflicto_resuelto` | Conflicto resuelto por la política (también idénticos, con `huella` y, en `conservar_ambos`, `nombre_final`) | 1 (contador), 2 (lista) |
| `conflicto_pendiente` | Con `preguntar` | 1 (panel no modal) |
| `conflicto_decidido` | Al aplicar una decisión | 1 |
| `reintento` | Antes de cada reintento | 2 |
| `error` | Error definitivo de un fichero | 1 |
| `aviso` | Ver §5.5 | 1 |
| `estado` | Cambio de `EstadoTarea` | 0 |
| `espacio_insuficiente` | ENOSPC real | 0 |
| `fin` | Siempre, el último, con el `Informe` | 0 |
| `cola` | Solo con `Opciones::eventos_cola` (la GUI siempre; la CLI con `--json --cola`): instantánea de la cola cuando cambia, como mucho cada 250 ms, y una última al terminar. Rediseño de la Fase 3 ([fase3-rediseno](fase3-rediseno.md), §2.4) | Cola de la ventana |

**`cola`** (`EstadoCola`) lleva los grandes pendientes en el orden en que se copiarán (`grandes`, los primeros 500, con `grandes_total` y `grandes_bytes`), el grupo de pequeños (`pequenos`, los 200 mayores, con `pequenos_total` y `pequenos_bytes`, y lo ya hecho del grupo en `pequenos_hechos` y `pequenos_en_curso`: el grupo entero es la suma de los tres; se copia en el orden del escaneo), lo que se copia ahora (`activos`: `id`, `ruta`, `tamano`, `hechos` —los bytes ya copiados de ese fichero— y `en_grupo`), lo que el usuario quitó (`apartados`, los primeros 500, con `apartados_total` y `apartados_bytes`), `orden_manual` y `umbral_pequeno`. Cada fichero va con su `id` (`IdFichero`, un número que asigna el escáner), que es lo que reciben las órdenes de cola del `Mando` (`mover`, `al_grupo`, `fuera_del_grupo`, `quitar`, `devolver`, `orden_automatico`). Los ficheros quitados se cuentan al final en `acciones.saltados_por_usuario` del informe (ausente si es 0) y no cambian el `resultado`.

**`progreso`**, desde el mismo rediseño (§2.4), lleva además, cuando hay datos: `capacidad_lectura` y `capacidad_escritura` (bytes/s que darían el origen y el destino si nada más frenara: los bytes copiados en la ventana de «qué limita» entre el tiempo que los ejecutores pasaron leyendo o escribiendo, repartido entre los que trabajaban a la vez), `coste_por_fichero` (µs de un ejecutor por fichero que no son leer, escribir, hashear ni esperar) y `reparto` (lista de `{"limitante":…,"fraccion":…}`, de mayor a menor, con la parte del tiempo de los ejecutores de la ventana que se lleva cada `Limitante`). Son campos opcionales nuevos: `v` sigue en 1.

El tiempo restante (`restante_s`) solo se da con `total_definitivo` y al menos 2 s de medidas; la velocidad es una media móvil exponencial de ~5 s. Así no salta de 2 minutos a 3 horas ([PRODUCTO](../PRODUCTO.md), principio 4).

## 8. Pausa y cancelación

`Mando` es clonable y se usa desde cualquier hilo. Por dentro: un `Mutex<estado>` + `Condvar` y un `AtomicBool` de cancelación.

- **Pausar**: el observador de cada ejecutor y verificador comprueba el estado en cada `trozo`/`hueco` (como mucho cada 1 MiB) y entre lotes, y espera en la `Condvar`. El escáner y el planificador comprueban antes de cada envío. No se cierra nada (los ficheros abiertos siguen abiertos). Se emite `estado pausada` y se anota en el diario. La pausa no detiene el hilo del diario (confirma lo pendiente).
- **Reanudar**: `notify_all`, `estado en_curso`.
- **Cancelar**: se activa el `AtomicBool` y se despierta a todos. El observador devuelve `Control::Cancelar`: el backend abandona el fichero, borra su temporal y responde `ErrorIo::Cancelado` (no cuenta como error). Las colas se vacían sin ejecutar. El diario confirma lo terminado y el estado `cancelada`. `fin` con resultado `cancelada`. Lo ya copiado se queda; la tarea es reanudable.
- Ctrl+C en la CLI = cancelar (un segundo Ctrl+C sale sin esperar; el diario permite reanudar igualmente).

## 9. Paquetes de trabajo

A, B y C empiezan a la vez sobre este esqueleto. D y E empiezan cuando C tiene `Motor::iniciar` funcionando con los dobles de prueba (pueden empezar antes contra los stubs si se coordinan).

### 9.A copyza-hash

Alcance: completar el crate; sin dependencias del workspace.

Tareas:
1. `Huella::desde_hex` y `FromStr` (mayúsculas y minúsculas, longitud por algoritmo), con lo que `Deserialize` queda listo.
2. `hash_lector` (buffer de 1 MiB, reintenta `Interrupted`) y `hash_fichero` (con la ruta en el error).
3. `manifiesto::escribir` y `manifiesto::leer` en formato `b3sum`/`sha256sum`, con el escape de `\` y saltos de línea de coreutils, modo binario `*` y rutas no UTF-8 (bytes). Rechazar XXH3 al escribir.
4. (Opcional, si sobra tiempo) BLAKE3 por subárboles con `blake3::hazmat` para hashear un fichero enorme en paralelo: `HashPorTrozos` que acepte trozos de tamaño potencia de dos fuera de orden y devuelva la misma huella que el flujo.

Criterios de aceptación (tests en `crates/copyza-hash`):
- Vectores conocidos: BLAKE3 de `""` y `"abc"` (los oficiales), SHA-256 de `""` y `"abc"`, XXH3-128 de `""`.
- `HashEnFlujo` con trozos de tamaños aleatorios da lo mismo que `hash_bytes` del total (proptest), para los tres algoritmos; `actualizar_ceros(n)` = `actualizar(&[0; n])`.
- Ida y vuelta `Huella` ↔ texto ↔ JSON; errores para hex impar, carácter no hex, longitud mala y algoritmo desconocido.
- Manifiesto: ida y vuelta con nombres raros (espacios, `\`, salto de línea, no UTF-8); un manifiesto generado por `b3sum` y otro por `sha256sum` (ficheros de ejemplo en `tests/datos/`) se leen bien; línea mal formada da `Manifiesto { linea }`.
- `hash_fichero` de un fichero temporal de 3 MiB + 1 byte = `hash_bytes` de su contenido.

### 9.B copyza-io

Alcance: `BackendBloqueante` y `SistemaNativo` para Linux, macOS y Windows según §10. Sin conocimiento del diario ni del hash.

Tareas:
1. `SistemaNativo`: `estado`, `listar`, `crear_carpeta`, `leer_enlace`, `crear_enlace`, `borrar_fichero`, `borrar_carpeta_vacia`, `sincronizar_carpeta`, `renombrar` (con y sin reemplazo, sin carreras).
2. `SistemaNativo::volumen`: tipo de sistema de ficheros, libre y total, `max_fichero`, `alineacion_directa`, reglas (`ReglasNombres::para` + consultas reales de mayúsculas en APFS/NTFS), solo lectura.
3. `validar_nombre`, `validar_ruta`, `clave_sin_mayusculas`.
4. `BackendBloqueante::copiar_lote` con las tres estrategias y la degradación clonar/núcleo → flujo; huecos; comprobación de origen cambiado; `fsync`; borrado del temporal en cualquier fallo o cancelación; respeto de `Control::Cancelar`.
5. `BackendBloqueante::leer_lote` con y sin caché (§10), con la alineación del volumen y la cola sin alinear del final del fichero.
6. `BackendBloqueante::capacidades` por tipo de sistema de ficheros y pareja de volúmenes.
7. `SistemaNativo::copiar_metadatos` por plataforma (§10), con fallos parciales en `InformeMetadatos`.
8. `ErrorIo::clase` completa con `raw_os_error` (§5.2).

Criterios de aceptación (tests en `crates/copyza-io`, con `tempfile`; los que dependan del sistema de ficheros se saltan con un mensaje si no se dan las condiciones, nunca fallan por entorno):
- Copia en flujo de 0 B, 1 B, 4 KiB − 1, 1 MiB, 1 MiB + 1 y 10 MiB: contenido idéntico; el observador recibe trozos en orden, sin solapes, que cubren todo; `datos_entregados = true`.
- Fichero disperso (1 GiB lógico con 2 trozos de datos): el destino sigue disperso (bloques asignados ≪ tamaño) y el observador recibe `hueco` donde toca.
- Clonado en Btrfs/XFS/APFS/ReFS si el `TMPDIR` lo es (si no, se salta); degradación a flujo en tmpfs/ext4 con `Via::Flujo` y datos entregados si `entregar_datos`.
- `Control::Cancelar` a mitad: no queda temporal y llega `ErrorIo::Cancelado`.
- Origen que crece durante la copia (hilo que escribe) → `OrigenCambiado`.
- `leer_lote` sin caché devuelve el contenido real y `Via::LecturaSinCache` en ext4/XFS/Btrfs/NTFS/APFS, `LecturaConCache` en tmpfs.
- `renombrar(Reemplazo::No)` sobre un destino existente → clase `YaExiste` y el destino intacto; `Reemplazo::Si` lo sustituye (también en Windows con el destino de solo lectura).
- `copiar_metadatos`: fechas (ns en Unix, 100 ns en Windows), permisos, un xattr de usuario y, en Windows, un ADS, sobreviven a la copia; en un enlace simbólico se fijan las fechas del enlace, no las del objetivo.
- `validar_nombre`: tabla de casos (`CON`, `con.txt`, `a:b`, `fin.`, `fin `, 256 bytes, no UTF-8 hacia NTFS) con su `MotivoNombre`.
- `clase()`: ENOSPC, EACCES, EIO, EXDEV, EEXIST (y sus equivalentes de Windows) dan la clase de la tabla §5.2.

### 9.C copyza-core

Alcance: el motor de §2-§8 sobre los traits de copyza-io, con dobles de prueba propios para no depender del avance de B.

Tareas:
1. `pruebas` (feature): `SistemaStd`/`BackendStd` mínimos con `std::fs` (para tests mientras B termina), `SistemaConFallos`/`BackendConFallos` (envoltorios que inyectan un `ErrorIo` en la n-ésima operación o por patrón de ruta) y `punto_de_fallo(PuntoDeFallo)` que aborta según `COPYZA_PUNTO_DE_FALLO` (sin coste si la feature está desactivada).
2. `Diario`: crear, abrir (con versión), registrar por grupos, fichero, errores, resumen, petición (rutas como `RutaEvento`); `pendientes`.
3. `Mando` (estado compartido, pausa con `Condvar`, cancelación).
4. Escáner en flujo, planificador (§2.4, §6), lotes, ejecutores con su observador (hash + progreso + pausa), canal de reintentos, verificadores, hilo del diario con `fsync` de carpetas, coordinador con progreso y `fin`.
5. `Motor::iniciar`, `reanudar` (§4.3), `verificar` (contra carpeta y contra manifiesto) y `simular`.
6. Mover: renombrado en el mismo volumen; copia + borrado del origen confirmado entre volúmenes; borrado final de carpetas vacías.
7. Fijar el JSON de cada evento con tests de referencia (§7).

Criterios de aceptación (tests en `crates/copyza-core/tests/`, con `BackendStd` y, cuando B lo tenga, también con el nativo):
- Copia de un árbol (carpetas anidadas, vacíos, 0 B, 3 MiB, enlace simbólico, nombre no UTF-8 en Unix): el destino es idéntico (contenido, enlaces, fechas de ficheros y carpetas); no quedan temporales (`es_temporal`); `fin` es el último evento y `inicio` el primero; `seq` creciente.
- Lectura única: con un `BackendStd` que cuenta lecturas, cada byte del origen se lee una vez en la copia (la verificación lee el destino, no el origen).
- Verificación: un backend que corrompe un byte al escribir provoca `verificacion_fallida`, reintento y, si persiste, `error` sin que el nombre final aparezca.
- Errores sin detener: un fichero ilegible (fallo inyectado `SinPermiso`) da un `error` con sugerencia y el resto se copia; el informe lo lista; resultado `completada_con_errores`.
- Reintentos: `EnUso` en el primer intento y bien en el segundo → `reintento` y fichero copiado.
- Disco lleno inyectado: estado `sin_espacio`, `espacio_insuficiente`, no queda temporal; `reanudar()` termina la copia.
- Conflictos: idénticos saltados sin escribir (contador de escrituras a cero); `saltar`, `reemplazar`, `reemplazar_si_mas_nuevo`, `conservar_ambos` (`foto (1).jpg`) y `preguntar` con `decidir` y `para_todos`.
- Previas: destino dentro del origen → `ErrorMotor::DestinoDentroDeOrigen`; colisión de mayúsculas simulada con reglas `distingue_mayusculas: Some(false)`; fichero de 5 GiB disperso hacia reglas FAT32 → `demasiado_grande` sin escribir nada.
- Pausa: tras `pausar`, los bytes hechos no cambian en 300 ms; tras `reanudar`, termina. Cancelar a mitad: resultado `cancelada`, sin temporales, diario `cancelada`, y `reanudar` del diario completa la copia.
- Diario: tras una copia con un fallo inyectado, `pendientes()` no la lista si terminó; la lista si se canceló. `Diario::abrir` de una versión 2 → `DiarioIncompatible`.
- Reanudación sin procesos: copia que se interrumpe en cada `PuntoDeFallo` simulando el corte con un pánico controlado en el doble de prueba, y `reanudar` → destino idéntico al origen, sin duplicados de «conservar ambos», sin temporales y, al mover, sin pérdida (cada fichero está en el origen o en el destino verificado).
- JSON: un test de referencia por cada tipo de evento compara `a_json` con una cadena fija (cambiarla obliga a pensar en la versión).
- Simular: no crea nada en el destino ni diario; emite `plan` por fichero.

### 9.D copyza-cli

Alcance: el binario `copyza` sobre la API pública de copyza-core.

Órdenes:
- `copyza cp [opciones] ORIGEN... DESTINO` y `copyza mv …` (si `DESTINO` existe y es carpeta, o hay varios orígenes, o acaba en `/`: `Destino::Carpeta`; si no, `Destino::Ruta`).
- `copyza verify ORIGEN DESTINO` y `copyza verify --manifiesto FICHERO CARPETA`.
- `copyza resume [ID|RUTA]` (sin argumento: la más reciente) y `copyza list` (tareas pendientes).
- Opciones: `--json` (eventos JSON por línea en stdout), `--detalle` (`eventos_por_fichero`), `--si-existe saltar|reemplazar|mas-nuevo|ambos` (no hay `preguntar` en la CLI salvo con `--interactivo`, fuera de la Fase 1), `--no-saltar-identicos`, `--verificar ninguna|normal|completa`, `--hilos N`, `--seguir-enlaces`, `--simular`, `--manifiesto FICHERO` (escribe el manifiesto con las huellas de `fichero_terminado` y de los idénticos de `conflicto_resuelto`; activa `calcular_huellas` y solo hashea el destino de lo que llegue sin huella), `--sin-metadatos`, `--diarios CARPETA`.
- Salida humana en stderr: una línea de progreso que se reescribe (solo si stderr es una terminal), errores según llegan y el informe al final. Con `--json`, nada más que JSON en stdout.
- Códigos de salida: 0 completada; 1 completada con errores; 2 uso incorrecto; 3 cancelada; 4 fallida (`ErrorMotor`).
- Ctrl+C: cancelar; el segundo, salir con 130.

Criterios de aceptación (`crates/copyza-cli/tests/`): cada orden de punta a punta en un temporal; `--json` produce solo líneas JSON válidas con `v`, `seq` y `tipo`, la primera `inicio` y la última `fin`; códigos de salida 0, 1, 2 y 3; `list` y `resume` tras una cancelación; `--simular` no escribe; `--manifiesto` se puede comprobar con `copyza verify --manifiesto`.

### 9.E Pruebas de integridad

Alcance: tests que intentan perder datos. Viven en `crates/copyza-core/tests/integridad_*.rs` y `crates/copyza-cli/tests/integridad_*.rs`. Pueden ser lentos: los pesados se marcan `#[ignore]` y la CI los ejecuta en un trabajo aparte con `--ignored` (solo Linux al principio).

Tareas y criterios:
1. **Rutas raras (proptest)**: árboles generados con nombres Unicode (NFC y NFD), espacios, saltos de línea, `\`, nombres de 255 bytes, rutas profundas, nombres que solo difieren en mayúsculas y, en Unix, bytes no UTF-8. Propiedad: tras copiar, o el destino tiene exactamente el mismo contenido que el origen para cada fichero, o hay un `error` que lo explica; nunca un fichero distinto ni un temporal.
2. **`kill -9` real**: se lanza `copyza cp` sobre un corpus mixto, se mata con SIGKILL en un instante aleatorio (y con `COPYZA_PUNTO_DE_FALLO` en cada punto de `PuntoDeFallo`), se ejecuta `copyza resume` y se compara todo con BLAKE3. Igual con `mv`: la unión de origen y destino contiene cada fichero exactamente una vez y entero. 50 repeticiones con semillas registradas.
3. **Corte de corriente**: en Linux, con LazyFS o `dm-flakey` si hay root (si no, se salta): se descartan las escrituras no sincronizadas en el instante del fallo y se comprueba que lo anotado como hecho en el diario está entero en el destino.
4. **Disco lleno real**: en Linux con un tmpfs de tamaño fijo si hay permisos (o una imagen loop), y en todas las plataformas con `SistemaConFallos`: la tarea pasa a `sin_espacio`, no hay temporales y al liberar espacio y reanudar termina bien.
5. **Errores de medio**: `BackendConFallos` con EIO intermitente → reintentos; EIO permanente → `error` con `dispositivo` y el resto copiado.
6. **Origen cambiante**: un hilo modifica ficheros mientras se copian → `origen_cambiado` o copia de una versión completa, nunca una mezcla.
7. Un documento corto `docs/diseno/pruebas-integridad.md` con cómo ejecutar cada batería y qué cubre.

## 10. Estrategia por plataforma

| | Linux | macOS | Windows |
|---|---|---|---|
| Clonar | `ioctl(FICLONE)` (Btrfs, XFS con reflink, bcachefs, ZFS ≥ 2.2) | `clonefile` (APFS; copia también los metadatos; el destino no puede existir) | `FSCTL_DUPLICATE_EXTENTS_TO_FILE` (ReFS, Dev Drive): destino reservado al tamaño, rangos alineados al clúster, mismo estado disperso |
| En el núcleo | `copy_file_range` en bucle (puede clonar en Btrfs/XFS; EXDEV entre sistemas de ficheros → flujo) | `fcopyfile(COPYFILE_DATA)` | `CopyFile2` (ODX, copia en el servidor SMB3) con `COPY_FILE_FAIL_IF_EXISTS` desactivado sobre el temporal |
| Flujo | `read`/`write` (rustix), buffer de 1 MiB, `fallocate` para reservar, `posix_fadvise(SEQUENTIAL)` en el origen | `read`/`write`, `F_PREALLOCATE` | `ReadFile`/`WriteFile` (std), `SetFileInformationByHandle(FileAllocationInfo)` |
| Huecos | `SEEK_DATA`/`SEEK_HOLE`; destino con `set_len` y solo los datos | `SEEK_DATA`/`SEEK_HOLE` (APFS; en HFS+ dan ENOTTY y se copia entero) | `FSCTL_QUERY_ALLOCATED_RANGES` + `FSCTL_SET_SPARSE` |
| `fsync` | `fsync` (fichero) y `fsync` de la carpeta | `F_FULLFSYNC` (el `fsync` de macOS no vacía la caché del disco) y `fsync` de la carpeta | `FlushFileBuffers`; carpetas: no hay, se usa `MOVEFILE_WRITE_THROUGH` |
| Lectura sin caché | `O_DIRECT` con buffers y longitudes alineados a `STATX_DIOALIGN` (o 4096); el último trozo se lee alineado y se recorta. Si `O_DIRECT` da EINVAL (tmpfs, algunos FUSE): `fsync` + `posix_fadvise(DONTNEED)` y lectura normal → `Via::LecturaConCache` y aviso | `F_NOCACHE`. No expulsa páginas ya en caché: antes de leer se hace `msync(MS_SYNC \| MS_INVALIDATE)` sobre un `mmap` del fichero (mejor esfuerzo; se documenta como garantía más débil). Hasta la Fase 2 iba precedido de un `F_FULLFSYNC` por fichero, que se quitó (ver «macOS: relectura sin caché» en fase2) | `FILE_FLAG_NO_BUFFERING` (+ `FILE_FLAG_SEQUENTIAL_SCAN` no), buffers, desplazamientos y longitudes alineados al sector (`FileStorageInfo`) |
| Renombrar sin reemplazar | `renameat2(RENAME_NOREPLACE)`; si no lo admite (EINVAL en algunos FS): `link` + `unlink` | `renamex_np(RENAME_EXCL)` | `MoveFileExW` sin `MOVEFILE_REPLACE_EXISTING`, con `MOVEFILE_WRITE_THROUGH` |
| Renombrar reemplazando | `rename` | `rename` | `MoveFileExW(MOVEFILE_REPLACE_EXISTING \| MOVEFILE_WRITE_THROUGH)`, quitando antes `FILE_ATTRIBUTE_READONLY` del destino |
| Fechas | `utimensat` (ns; `AT_SYMLINK_NOFOLLOW` en enlaces); la de creación no se puede fijar | `setattrlist` (creación, modificación, acceso) | `SetFileInformationByHandle(FileBasicInfo)` (creación, modificación, acceso, cambio) |
| Permisos y atributos | `fchmod` (modo completo, incluidos setuid/sticky si se es dueño); `fchown` solo con `propietario` | igual + `chflags` (uchg, hidden) | atributos (oculto, sistema, solo lectura, archivo) en `FileBasicInfo`; solo lectura al final |
| xattrs | `llistxattr`/`lgetxattr`/`lsetxattr` (espacios `user.` y, como root, `trusted.`/`security.`; `security.capability` necesita CAP_SETFCAP → aviso) | `fcopyfile(COPYFILE_XATTR)` (incluye etiquetas de Finder y `com.apple.quarantine`) | — |
| ACL | POSIX como xattrs `system.posix_acl_access`/`_default` | `fcopyfile(COPYFILE_ACL)` | `GetSecurityInfo`/`SetSecurityInfo` (DACL; dueño solo como administrador) |
| Flujos alternativos | — | resource fork vía `COPYFILE_XATTR` | ADS con `FindFirstStreamW`/`FindNextStreamW`, copiados como `fichero:flujo` |
| Enlaces simbólicos | `symlinkat`/`readlinkat` | igual | `CreateSymbolicLinkW` con `SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE`; sin modo desarrollador → `sin_permiso` con sugerencia `activar_enlaces_windows`. Uniones (*junctions*) como enlaces a carpeta |
| Rutas largas | 4096 bytes | 1024 bytes | prefijo `\\?\` en todas las llamadas de windows-sys (std ya lo pone en las suyas) |
| Tipo de FS | `statfs.f_type` | `statfs.f_fstypename` | `GetVolumeInformationByHandleW` |
| Mayúsculas | se asume que distingue (salvo FAT/exFAT/NTFS montados, `casefold` de ext4) | `pathconf(_PC_CASE_SENSITIVE)` | `FILE_CASE_SENSITIVE_SEARCH` del volumen (y el atributo por carpeta de WSL) |

Notas:
- **macOS y la verificación sin caché** es la garantía más débil de las tres. Se marca en el evento (`verificacion_con_cache` si no se pudo invalidar) en lugar de fingir.
- **Btrfs**: `O_DIRECT` en la lectura funciona y sigue comprobando las sumas propias de Btrfs; en la escritura no se usa (desactiva la compresión y fue más lento en el spike).
- En Windows, `std::fs::rename` ya reemplaza; para `Reemplazo::No` hay que ir a `MoveFileExW`.

## 11. Fuera de la Fase 1 (y por qué)

- Cola por disco físico, io_uring/IoRing, orden físico de lectura, doble buffer, `syncfs` agrupado (`Sincronizacion::Agrupada`) y `openat` relativo a la carpeta: Fase 2, sin cambiar los traits.
- Reanudar a mitad de un fichero grande: exige guardar el estado de BLAKE3 por subárboles; se decidirá con medidas.
- Conservar enlaces duros, preguntar conflictos de forma interactiva en la CLI, renombrar nombres inválidos automáticamente: después de la Fase 1.
- Historial y `copyza report`: Fase 3 (el diario de las tareas con errores se conserva para eso).
