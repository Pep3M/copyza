# Fase 8: integridad avanzada y extras

Estado: primera parte (§1-§5) hecha en la rama `fase8a`; segunda parte
(§7-§10) hecha en la rama `fase8b`: copias programadas, copia en el servidor
de un NAS, destinos S3 y el estado del NVMe copy offload (que aún no está en
el núcleo).

Todo lo de esta primera parte vive en `copyza_core::integridad` (un módulo por
apartado) y en cuatro órdenes de la CLI. No toca el camino de la copia normal:
ninguna opción nueva cambia lo que hace `copyza cp` sin ella. La regla que
manda en todo el apartado es la del proyecto, **cero pérdidas**: ninguna de
estas funciones sobrescribe ni borra un dato bueno, ni siquiera ante un fallo
a mitad, y lo peligroso exige confirmación explícita.

## 1. Piezas comunes (`integridad/mod.rs`)

- **Recorrido propio** (`recorrer`): lista una carpeta entera **sin seguir
  enlaces simbólicos** (`symlink_metadata`), ordenada por la ruta relativa en
  bytes, con los errores de listado recogidos aparte (una carpeta ilegible no
  para el resto). No usa el escáner del motor porque aquí no hay destino,
  diario ni eventos: hace falta la lista entera y ordenada (el manifiesto y el
  registro de recuperación tienen que salir siempre en el mismo orden).
- **Rutas seguras** (`ruta_segura`): toda ruta que viene de un fichero
  (manifiesto, registro de recuperación) se rechaza si es absoluta, tiene
  `..`, `.`, un prefijo de Windows o está vacía. Sin esto, un manifiesto con
  `/etc/passwd` o `../../x` haría leer (en `verify`) o **escribir** (en
  `reparar`) fuera de la carpeta. Además, antes de escribir, cada carpeta
  intermedia entre la raíz y el fichero tiene que ser una carpeta de verdad,
  no un enlace (la misma defensa que el motor, §6.3 de [fase1](fase1.md)).

## 2. Manifiestos y «verificar carpeta contra manifiesto»

Ya había: `copyza cp --manifiesto F` (manifiesto del destino con las huellas
del motor), la lectura y escritura del formato de `b3sum`/`sha256sum` en
copyza-hash (con escapes de coreutils) y `copyza verify --manifiesto F
CARPETA`, que relee sin caché e informa de los que **difieren** y los que
**faltan**. SHA-256 ya estaba con `sha2` (RustCrypto, Rust puro).

Se añade:

- `copyza manifiesto CARPETA -o F [--algoritmo blake3|sha256]
  [--recuperacion PCT]`: manifiesto de una carpeta cualquiera, sin copiar. El
  fichero se escribe en un temporal y se renombra (un manifiesto a medias no
  sustituye nunca a uno bueno). Si `F` está dentro de la carpeta, no entra en
  sí mismo, ni tampoco su registro de recuperación. Los enlaces no entran (no
  tienen contenido propio; `b3sum` los seguiría y daría la huella de otro
  fichero).
- `copyza verificar` como alias en español de `copyza verify`.
- **Sobran**: con `--manifiesto`, al terminar se recorre la carpeta y se
  listan los ficheros que no están en el manifiesto. Son un **aviso** (código
  5), no un error: `b3sum --check` los ignora y es normal añadir ficheros
  después, pero quien verifica una copia quiere saberlo. El manifiesto y su
  registro no cuentan como sobrantes.
- El informe queda así: correctos, difieren (error), faltan (error), sobran
  (aviso). En `--json`, los sobrantes salen en un objeto final
  `{"evento":"sobrantes",…}` tras los eventos del motor.
- Las rutas del manifiesto pasan por `ruta_segura` también en `verify`.

## 3. Registros de recuperación (estilo PAR2)

`copyza manifiesto CARPETA -o F --recuperacion 10` escribe, además de `F`,
`F.copyza-rec` con un 10 % de datos de paridad Reed-Solomon. `copyza reparar
CARPETA --manifiesto F` (o `--recuperacion F.copyza-rec`) comprueba bloque a
bloque y repara lo dañado; con `--comprobar` solo dice qué está dañado y si se
puede reparar.

**Crate**: `reed-solomon-simd` 3.1 (MIT y BSD-3-Clause, Rust puro con SIMD
detectado en tiempo de ejecución en x86-64 y AArch64 y código genérico en el
resto, O(n log n), hasta 32 768 bloques de datos y 32 768 de paridad por
grupo). Frente a `reed-solomon-erasure`: esta es GF(2^8) y se limita a 256
bloques por grupo (habría que trocear mucho más), y su versión rápida compila
C. `reed-solomon-simd` solo trae `fixedbitset` y `once_cell`.

**Modelo** (el de PAR2, simplificado):

- Los ficheros del manifiesto, en su orden, forman un **flujo lógico**
  continuo (sin relleno entre ficheros: con 100 000 ficheros pequeños, el
  relleno haría la paridad más grande que los datos). El flujo se parte en
  bloques de `B` bytes; el último se rellena con ceros.
- `B` = potencia de dos de `total / 8192`, entre 4 KiB y 1 MiB: unos 8 000
  bloques, granularidad fina en carpetas pequeñas y bloques de 1 MiB a partir
  de 8 GiB.
- Los bloques se agrupan en **grupos contiguos** de `K = 16 MiB / B` bloques
  (de 16 a 4 096) y cada grupo tiene `R = ⌈K · PCT / 100⌉` bloques de
  paridad. Un grupo con `D` bloques dañados se repara si `D ≤ R` y quedan
  `K + R − D` bloques sanos. Grupos contiguos y no un único grupo global para
  que la memoria tenga un tope (16 MiB de datos más la paridad) y se lea todo
  en una sola pasada; el precio es que el daño tiene que estar repartido:
  con un 10 %, hasta 1,6 MiB seguidos por cada 16 MiB, que es de sobra para
  sectores defectuosos y mucho menos de lo que aguantaría un grupo global.
- Cada bloque (de datos y de paridad) lleva su huella BLAKE3 (16 bytes) en la
  cabecera: es lo que dice **qué** bloques están dañados (Reed-Solomon aquí
  corrige borrados, no errores sin localizar).
- La cabecera lleva la tabla de ficheros (ruta, tamaño y BLAKE3 completo de
  cada uno) y su propia huella, y va **dos veces**: al principio y al final
  (con un pie que dice su longitud), porque si se daña la cabecera el resto
  no sirve. Formato exacto en `integridad/recuperacion.rs`.

**Reparar sin riesgo**: un fichero dañado nunca se toca en su sitio. Se copia
a un temporal junto a él (leyendo lo que se pueda y con ceros donde no), se
ajusta al tamaño esperado, se escriben los bloques reconstruidos, se
sincroniza y **solo si la huella del fichero entero coincide con la de la
tabla** se renombra sobre el dañado. Si no coincide (más daño del que cubre la
paridad), se borra el temporal y el fichero queda como estaba. Así reparar
nunca empeora nada. Un fichero que falta se recrea igual (todos sus bloques
son borrados) si la paridad alcanza.

## 4. Modo disco dañado (`copyza cp --rescate`)

Para sacar lo legible de un disco que da errores de lectura. No pasa por el
motor (no hay verificación posible contra un origen que no se puede leer, y el
motor reintenta y falla el fichero entero), sino por `integridad::rescate`:

- Lectura con **bloques decrecientes**: 1 MiB; si da error de lectura, ese
  tramo se relee en bloques de 64 KiB; el que falle, en 4 KiB; y el que falle,
  en 512 B. Un bloque de 512 B que falla se da por perdido y se rellena con
  ceros.
- **Errores de lectura** son EIO, ENXIO, ENODATA y EBADMSG en Unix, y
  ERROR_CRC, ERROR_SECTOR_NOT_FOUND, ERROR_READ_FAULT, ERROR_IO_DEVICE y
  ERROR_GEN_FAILURE en Windows. Cualquier otro error (permisos, no existe) es
  un fallo del fichero, como en una copia normal.
- **Reintento al final**: cuando se ha leído todo, los rangos perdidos se
  vuelven a intentar en bloques de 512 B (`--reintentos N`, 1 por defecto).
  Es lo que hace ddrescue con el *scraping*: muchos sectores débiles se leen
  a la segunda.
- Lo perdido va al **informe** (por fichero, rangos y bytes) y a un **mapa**
  con la sintaxis de los bloques de un mapfile de ddrescue
  (`0x<pos>  0x<tamaño>  +|-`), una sección por fichero. Por defecto,
  `copyza-rescate.mapa` dentro de la carpeta de destino (o `DESTINO.mapa` si
  se rescata un solo fichero); `--mapa F` para elegirlo.
- **Nunca sobrescribe**: si el fichero de destino ya existe, se salta. Un
  rescate puede rellenar con ceros un fichero entero si el disco se muere a
  mitad, y eso no puede pisar una copia buena anterior. Cada fichero se
  escribe en un temporal y se renombra al terminar, como en la copia normal.
- Se lee con caché (sin E/S directa): el núcleo ya reintenta por página y
  así funciona igual en los tres sistemas. Diferencia con ddrescue, que en su
  primera pasada salta por delante de las zonas malas para no machacar un
  disco moribundo: aquí la bajada de bloques es local. Para discos muy
  dañados sigue siendo mejor ddrescue sobre el dispositivo entero; este modo
  es para rescatar ficheros de un sistema de ficheros que aún se monta.
- `--rescate` solo vale con `cp` (con `mv` se rechaza: nunca se borra un
  origen dañado), y no admite `--simular` ni `--manifiesto`.

Los tests usan una fuente falsa (`FuenteRescate`) que devuelve EIO en rangos
fijos, en rangos que fallan solo las primeras N veces (para el reintento) y
en ficheros enteros.

## 5. Espejo con vista previa obligatoria de borrados (`copyza espejo`)

`copyza espejo ORIGEN DESTINO` calcula el plan: **copiar** (está en el origen
y no en el destino), **actualizar** (en los dos, distinto tamaño, fecha de
modificación con más de 2 s de diferencia o, con `--comparar`, distinto
contenido) y **borrar** (en el destino y no en el origen, o de tipo distinto).
Sin más opciones **solo muestra el plan** y no escribe nada.

- `--aplicar` hace las copias y actualizaciones. Si el plan tiene borrados,
  además hace falta `--confirmar-borrados` (si no, no se hace **nada** y se
  dice cuántos borrados hay; `--sin-borrar` copia y actualiza sin borrar).
- Si se borraría **más del 50 %** de los ficheros del destino, hace falta
  además `--borrado-masivo`. Es la protección contra el caso típico de
  pérdida en los sincronizadores: el origen es una carpeta de un disco
  desmontado (vacía o casi) y el espejo vacía el destino.
- Con el **origen vacío o inexistente** no se hace nada, sin opción que lo
  salte: o el origen está desmontado o el usuario quiere vaciar el destino, y
  para eso no hace falta Copyza.
- **Nada se borra de verdad**: lo «borrado» se mueve (renombrado, en el mismo
  volumen: instantáneo y sin copiar datos) a
  `DESTINO/.copyza-cuarentena/AAAA-MM-DD_HHMMSS/<ruta>`. Se deshace con
  moverlo de vuelta y se vacía borrando la carpeta. No se usa la papelera del
  sistema: el crate `trash` está marcado como sin mantener, trae la crate
  `windows` y objc2, y en discos externos la papelera a menudo no existe
  (Windows no tiene papelera en medios extraíbles) o está en otro volumen
  (habría que copiar). Si un borrado tendría que cruzar de volumen (una
  carpeta montada dentro del destino), no se hace y se informa: nunca se
  copia y se borra.
- **Orden**: primero los borrados (a la cuarentena) y luego las copias. Así un
  destino que no distingue mayúsculas (o normalización Unicode, macOS) no
  pierde el fichero recién copiado: con `Foto.jpg` en el origen y `foto.jpg`
  en el destino, el plan dice borrar `foto.jpg` y copiar `Foto.jpg`; borrando
  después, se movería a la cuarentena justo lo que se acaba de copiar.
  Borrar primero es seguro porque borrar es reversible.
- **Defensas**: el recorrido no sigue enlaces (un enlace del destino que
  apunta fuera se mueve él, no lo que apunta); antes de mover cada entrada se
  comprueba otra vez que sigue sin estar en el origen (o con otro tipo), que
  sigue siendo lo que se planificó y que ninguna carpeta intermedia es un
  enlace; origen y destino no pueden ser el mismo ni estar uno dentro del
  otro; la cuarentena y los temporales del motor no se tocan nunca.
- Las copias van por el motor (las mismas garantías que `copyza cp`:
  temporal, verificación, diario), una tarea por carpeta con cambios, con
  «reemplazar» para las actualizaciones.
- **Ventana**: no hay diálogo todavía. El plan se puede pedir en JSON
  (`--json`) y la confirmación necesita la lista de borrados, así que el
  diálogo encaja con las copias programadas (§7), que son las que más lo
  necesitan.

## 6. Interfaz

En esta parte no cambia nada visible. Los manifiestos de la ventana se guardan
en el historial (fase3 §3.4), no junto a los datos, y el registro de
recuperación solo tiene sentido junto a los datos; un interruptor en Ajustes
que no hiciera eso confundiría. Va con la segunda parte: la pantalla de
espejo y copias programadas tendrá el diálogo de borrados y la opción de
recuperación.

## 7. Copias programadas (`copyza programar`)

Crate nuevo `copyza-programar` (sin dependencias de red ni de interfaz:
serde y thiserror) y la orden `copyza programar añadir|lista|quitar|ejecutar`.

### 7.1 Qué se guarda

`programadas.json` en la carpeta de configuración (la misma que
`copyza-vista`), con versión (se rechaza una más nueva), cerrojo
(`programadas.cerrojo`, `File::lock`) y escritura atómica (temporal, fsync,
rename). Cada tarea: id de 8 hexadecimales, nombre, horario (cada día a una
hora, unos días de la semana a una hora, o cada N horas), el trabajo (una
copia con sus opciones de `cp`, o un espejo), dónde quedó registrada y la
última ejecución. Las rutas locales se guardan absolutas; las remotas y
`s3://` tal cual. `añadir` valida las opciones de `cp` con el mismo `clap`
de la orden (así no hay dos analizadores), y rechaza `--simular`, `--json`,
`--rescate` y `mv`: una tarea sin nadie delante no mueve ni simula.

### 7.2 El programador del sistema, sin demonio propio

| Sistema | Cómo | Por qué |
|---|---|---|
| Linux con systemd | `copyza-programada-<id>.{service,timer}` en `$XDG_CONFIG_HOME/systemd/user`, `Persistent=true`, `systemctl --user daemon-reload` y `enable --now` | Si el equipo estaba apagado a la hora, se ejecuta al encender. Se detecta con `systemctl --user show-environment` (falla sin sesión de usuario). |
| Linux sin systemd | una línea de `crontab` con la marca `# copyza-programada:<id>` | Para quitarla se filtra por la marca y no se toca el resto de la tabla. |
| macOS | `~/Library/LaunchAgents/org.copyza.programada.<id>.plist` con `StartCalendarInterval`, `launchctl bootstrap gui/<uid>` (y `load -w` si falla) | Agente de usuario: sin contraseña de administrador. |
| Windows | `schtasks /Create /TN \Copyza\<id> /XML` (UTF-16), `InteractiveToken`, `StartWhenAvailable`, `IgnoreNew` | Sin administrador; si el equipo estaba apagado, al volver; nunca dos a la vez. |

La orden que se registra es siempre `<este copyza> programar ejecutar <id>`:
la definición de la tarea vive en el JSON y no en la unidad, así cambiarla
no exige registrar otra vez. Si registrar falla a medias se deshace lo
hecho. `COPYZA_PROGRAMADOR=ninguno` solo guarda (lo usan los tests: nunca
tocan el systemd, launchd ni schtasks de nadie; la ejecución de órdenes va
por un `trait Ordenes` que los tests sustituyen). En la CI de macOS y
Windows un test (`de_verdad_en_la_ci`, solo con `CI` y `GITHUB_ACTIONS`)
registra y quita una tarea de verdad en el runner.

### 7.3 Ejecutar sin nadie delante

- Cerrojo por tarea (`programada-<id>.cerrojo`, `try_lock`): si la
  anterior sigue, esta no empieza.
- **Disco desconectado**: si el destino (o su carpeta madre) no existe, no
  se hace nada. Al crear la tarea se anota si el destino estaba en otro
  sistema de ficheros que `/` (`st_dev`); si al ejecutar está en el de `/`,
  es que el disco no está montado y se escribiría en el punto de montaje
  vacío: tampoco se hace nada.
- **Copia**: `copyza cp` con las opciones guardadas (por defecto
  `--si-existe saltar`, como siempre: nada se sobrescribe).
- **Espejo**: el plan de `copyza espejo` (§5) con todas sus protecciones
  (origen vacío o desmontado, más del 50 %): si es masivo **no se hace nada
  en absoluto**, ni copias. Si la tarea se creó sin `--confirmar-borrados`
  copia y actualiza pero no borra nada y lo avisa. Con
  `--confirmar-borrados` (al crearla se enseña el plan entero y su lista de
  borrados, y se rechaza si ya es masivo) mueve a la cuarentena del destino
  lo que sobra.
- El resultado se guarda en la tarea (`ultima`), sale en `copyza programar
  lista` y en una notificación del sistema (`notify-send`, `osascript`, un
  toast de PowerShell; `COPYZA_SIN_NOTIFICACIONES` la quita). Las copias
  pasan por el motor, así que además quedan en el historial como cualquier
  otra.

**Decisión: no se exige la misma lista de borrados en cada ejecución.** El
esbozo proponía guardar la huella de la lista confirmada y no borrar si
cambiaba. Pero un espejo que se repite tiene, por definición, borrados
nuevos cada vez (lo que se borró en el origen desde la última), así que esa
regla lo dejaría sin borrar nunca y la confirmación no serviría de nada. Lo
que protege de verdad es: la confirmación explícita al crearla con la lista
delante, el umbral del 50 % y el origen vacío o desmontado (que bloquean
todo), y que «borrar» es mover a la cuarentena, que se puede deshacer. La
huella se guarda igualmente, para el registro.

### 7.4 Límites conocidos

- systemd: sin `loginctl enable-linger` los temporizadores de usuario solo
  corren con la sesión abierta. No se activa solo (cambia algo del sistema);
  `programar añadir` lo explica.
- cron no tiene sesión gráfica: la notificación puede no salir; el resultado
  sigue en `programar lista`.
- Windows: el Programador de tareas abre un instante una consola al lanzar
  `copyza.exe` (es un programa de consola). Evitarlo exige un lanzador sin
  consola; queda para la fase de paquetes.

### 7.5 Interfaz

Mínima y con los mismos componentes: en «Nueva copia», un botón
«Programar…» (solo para copias, no para mover) abre en línea la hora y
«Cada día / De lunes a viernes / Fines de semana»; en Ajustes, una sección
nueva «Copias programadas» con la lista, «Ejecutar ahora» y «Quitar».
La lista se lee del JSON con `copyza-programar`; añadir, quitar y ejecutar
lanzan el `copyza` que acompaña a la aplicación (como los equipos de la
Fase 5), porque es ese programa el que queda registrado en el sistema. El
espejo no está en la ventana, así que el diálogo de la lista de borrados
tampoco: en la CLI la lista se enseña siempre antes de confirmar.

## 8. Copia en el servidor de un NAS

Cuando origen y destino están en el mismo servidor de red, la copia del
sistema (`copy_file_range`, `CopyFile2`, `copyfile`) le pide al servidor
que copie él (NFS 4.2 `COPY`, SMB2/3 `FSCTL_SRV_COPYCHUNK`): los datos no
viajan por la red dos veces.

- `Backend::copia_en_servidor(origen, destino) -> Soporte` (por defecto
  `No`), que `BackendBloqueante` responde con `copyza_io::copia_en_servidor`:
  solo si los dos volúmenes son de red y del mismo tipo (NFS/NFS o
  SMB/SMB).
  - **Linux**: se busca el montaje en `/proc/self/mountinfo` por
    `major:minor` del `st_dev` (con caché). NFS solo con `vers=4.2` (la 4.0
    y 4.1 no tienen `COPY`; `copy_file_range` copiaría por el cliente);
    `cifs`/`smb3` salvo `vers=1.0`. FUSE (sshfs, rclone) no cuenta.
  - **Windows**: `CopyFile2` ya hace copychunk y ODX; se detecta SMB con
    `FileRemoteProtocolInfo` (`WNNC_NET_SMB`), y el tipo del volumen pasa a
    ser SMB.
  - **macOS**: `copyfile` en SMB hace copia en el servidor si el servidor
    la ofrece; se responde «probar» (sin comprobar en un Mac con NAS).
- El planificador, en `auto`, si el backend dice que el servidor copia,
  pide `EnNucleo` **antes que clonar** (en la primera prueba contra Samba,
  clonar fallaba y todo acababa en flujo: en un recurso de red el clonado
  casi nunca funciona, y si el servidor puede clonar ya lo hace él dentro
  de su copia) y aunque haya que verificar,
  con el motivo nuevo `MotivoEstrategia::CopiaEnServidor` (sale en
  `--detalle` y en `--json`). La verificación no cambia: se relee el destino
  entero y se compara con el hash del origen.
- Si el backend degrada (devolvió flujo), se anota la pareja de volúmenes
  (`no_en_servidor`) y no se vuelve a pedir. Como el planificador va por
  delante de los ejecutores, la memoria vale para lo que se planifica
  después.
- Prueba: `copia_en_servidor.rs` en copyza-core (backend de pega) y, en
  `prueba-rama.yml`, un Samba dentro del runner de Linux montado con
  `vers=3.1.1` y `tests/smb.rs` de la CLI (`COPYZA_PRUEBA_SMB`), que copia
  dentro del recurso, exige el motivo `copia_en_servidor` y compara el
  destino.

Lo que no se hace: ofrecerlo por el agente remoto de la Fase 5 (allí origen
y destino ya están en el mismo equipo y el agente usa el mismo motor, así
que llega solo si ese equipo monta el NAS).

## 9. NVMe copy offload

Estado (diciembre de 2026): **no está en el núcleo**. La serie «Block
storage copy offloading» (`REQ_OP_COPY` en el bloque, NVMe, nvmet,
device-mapper y null_blk) se volvió a mandar en abril de 2026 y en mayo
seguía en revisión con fallos de blktests; el núcleo de este equipo (7.3)
no tiene `queue/copy_max_bytes` en sysfs. Cuando entre, llegará por
`copy_file_range` dentro de un mismo sistema de ficheros, que es justo la
copia del sistema (`EnNucleo`) que el planificador ya pide cuando no se
puede clonar y no hay que verificar con flujo propio. Faltará entonces:
leer `queue/copy_max_bytes` para saber si el disco lo ofrece, medirlo en
`docs/benchmarks/protocolo.md` y, si compensa, pedirlo también con
verificación (como la copia en el servidor de §8). No se deja código de
detección muerto: sin el núcleo no hay forma de probarlo.

## 10. Destinos en la nube (`copyza cp ORIGEN s3://cubo/prefijo`)

Crate nuevo `copyza-nube`. No es un sistema de ficheros ni pasa por el
motor: es un destino propio con su propia garantía.

- **Rutas**: `s3://cubo/prefijo/` (o varios orígenes) sube dentro
  (`prefijo/Fotos/…`); `s3://cubo/clave` con un solo fichero lo sube con
  ese nombre. Los enlaces simbólicos y las entradas especiales no se suben
  (se avisa); los nombres que no son UTF-8 dan error (las claves lo son).
- **Credenciales** como las herramientas de AWS: `AWS_ACCESS_KEY_ID`,
  `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_PROFILE`/`--perfil` con
  `~/.aws/credentials` y `~/.aws/config`, región de `AWS_REGION`/`--region`
  o el perfil (R2: `auto`), servidor de `AWS_ENDPOINT_URL(_S3)`/`--servidor`
  (con servidor propio, estilo ruta; con AWS, estilo de host salvo cubos con
  puntos). El secreto va en un tipo `Secreto` cuyo `Debug` y `Display` son
  `***` y no sale en errores, eventos, diario ni historial (hay tests que lo
  buscan en todo eso).
- **Integridad**: cada petición va firmada con SigV4 incluyendo el SHA-256
  del cuerpo (el servidor rechaza un cuerpo distinto); cada objeto y parte
  lleva `x-amz-checksum-sha256`; al acabar, `HEAD` con
  `x-amz-checksum-mode: ENABLED` y se compara con lo calculado al leer el
  origen (el compuesto `sha256(sha256(p1)‖…‖sha256(pN))-N` en uno por
  partes). Si el servidor no guarda sumas, se comprueba el tamaño y se dice
  en el resumen. Si el origen cambia durante la subida (tamaño o fecha), la
  subida se cancela y es un error.
- **Sin sobrescribir**: lo que ya existe se salta (código 5) salvo con
  `--si-existe reemplazar`, y además cada `PUT` y cada
  `CompleteMultipartUpload` lleva `If-None-Match: *`, así que si otro lo
  crea a la vez el servidor lo impide. `mas-nuevo` y `ambos` no tienen
  sentido aquí y se rechazan, igual que `mv`, `--simular`, `--manifiesto`,
  `--limite` y `--rescate`.
- **Por partes y reanudable**: hasta `--tam-parte` (16 MiB; mínimo 5 MiB,
  el de S3) un `PUT`; si no, subida por partes (como mucho 10 000; si no
  caben, partes más grandes). Cada parte confirmada se anota en un diario
  redb (`<diarios>/nube/<id>.redb`, id = hash de orígenes, destino y
  servidor) con durabilidad inmediata. Volver a lanzar la misma orden
  pregunta al servidor qué partes tiene (`ListParts`), sube solo las que
  faltan y termina; si la subida caducó (`NoSuchUpload`), empieza de nuevo;
  si se completó justo antes de un corte, lo reconoce por la suma. Lo ya
  subido y sin cambios no se vuelve a subir.
- Errores de red y respuestas 5xx o 429 se reintentan con espera creciente
  (firmando de nuevo cada intento).
- **Ctrl+C**: corta el proceso; como cada parte está anotada, se reanuda
  con la misma orden. La subida a medias queda en el servidor hasta que se
  reanude o la borre una regla de ciclo de vida.

**Dependencias (decisión)**: ureq 3 (HTTP síncrono, sin tokio, con rustls y
ring, el mismo proveedor que copyza-net, y las raíces de `webpki-roots`;
`AWS_CA_BUNDLE` añade las de un servidor propio) y la firma SigV4 propia
(~200 líneas, con los vectores de la documentación de AWS como tests). El
SDK de AWS arrastra tokio, hyper y aws-lc-rs (CMake y un compilador de C) y
varios cientos de crates; reqwest, tokio y hyper; rusty-s3 y similares
ahorran la firma pero no el resto. Con ureq entran 4 crates nuevos
(`ureq`, `ureq-proto`, `utf8-zero`, `webpki-roots`), todos con licencias
admitidas por `deny.toml`.

**Pruebas**: un S3 de pega en un hilo (`copyza-nube/tests/comun`) que
**comprueba la firma** recalculándola, el SHA-256 del cuerpo y las sumas
como S3, con fallos inyectables (una parte que da 500, subidas que
caducan, 403, servidor sin sumas): subida entera y por partes, reanudación
por la parte que falta, origen cambiado, objetos que existen, enlaces y
credenciales que no salen. En `prueba-rama.yml`, un MinIO dentro del
runner de Linux (`COPYZA_PRUEBA_S3`) con la CLI de verdad. Nunca cuentas
reales; R2 y S3 de verdad van al protocolo manual.

Lo que no hace aún: descargar de la nube (`s3://` como origen), la nube en
la ventana, el historial de las subidas (no pasan por el motor) y subir
varias partes a la vez (una conexión; la memoria es una parte).
