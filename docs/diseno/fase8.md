# Fase 8: integridad avanzada y extras

Estado: primera parte (§1-§5) hecha en la rama `fase8a`; segunda parte (§7)
solo esbozada, la hará otro agente.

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

## 7. Segunda parte (esbozo, para otro agente)

- **Copias programadas**: perfiles con un horario guardados en la
  configuración y ejecutados por el programador del sistema (systemd
  `--user` timers en Linux, `launchd` en macOS, Programador de tareas en
  Windows) que lanza `copyza cp` o `copyza espejo --aplicar` sin ventana.
  Nada de demonio propio. Un espejo programado no puede preguntar: se
  guarda la huella de la lista de borrados confirmada y, si el plan de una
  ejecución tiene borrados nuevos o pasa del 50 %, no borra y avisa.
- **Server-side copy en NAS**: SMB2/3 `FSCTL_SRV_COPYCHUNK` y NFS 4.2
  `COPY`. En Linux `copy_file_range` ya lo usa cuando el cliente del núcleo
  lo soporta; falta detectar cuándo no (CIFS antiguo, montajes FUSE) y
  ofrecerlo por el agente remoto de la Fase 5. En Windows `CopyFile2` ya hace
  ODX y copychunk.
- **NVMe copy offload**: el comando Copy de NVMe (TP 4065) aún no tiene una
  llamada estable en el núcleo de Linux (hay parches de `copy_file_range`
  hacia `REQ_OP_COPY`). Cuando entre, llega solo por `copy_file_range`; solo
  hará falta medirlo y que el planificador lo prefiera.
- **Destinos en la nube** (S3, R2…): un backend de destino propio (no un
  sistema de ficheros) con subida por partes, comprobación con
  `x-amz-checksum-sha256` y reanudación desde el diario. Probarlo exige una
  cuenta; en la CI, MinIO.
