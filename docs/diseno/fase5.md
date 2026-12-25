# Fase 5: red entre equipos de casa

Copiar entre los equipos de casa (portátil, sobremesa, NAS, un servidor) sin pasar por una carpeta compartida, con la misma garantía que en local: lo que aparece con su nombre en el destino está entero y verificado con BLAKE3. Esta fase llega en dos mitades:

- **Primera mitad (hecha)**: el agente `copyza agent` por stdio con destinos SSH como rsync, el protocolo, el empaquetado de ficheros pequeños, la compresión zstd con salto por tipo, la deduplicación por hash y la reanudación por trozo.
- **Segunda mitad (diseñada aquí, §10-§13)**: delta por trozos definidos por el contenido, QUIC nativo con varios flujos, descubrimiento mDNS con emparejamiento por código y clave fijada, y los equipos emparejados como destinos en la interfaz.

Código: `crates/copyza-net` y `crates/copyza-cli/src/remoto.rs`. Pruebas: `crates/copyza-net/tests/red.rs` (en memoria) y `crates/copyza-cli/tests/red.rs` (el agente de verdad por tuberías).

## 1. Uso

```sh
copyza cp Fotos pepe@nas:/srv/copias/        # a otro equipo
copyza cp pepe@nas:/srv/copias/Fotos ~/      # desde otro equipo
copyza cp --ssh "ssh -p 2222" Fotos nas:copias/
copyza cp --copyza-remoto /opt/copyza/bin/copyza Fotos nas:copias/
copyza cp --compresion no Fotos nas:copias/  # auto (por defecto), no, 1-19
```

- La ruta remota es como en rsync y scp: `[usuario@]host:ruta`, también `usuario@[fe80::1]:ruta`. Relativa, va desde la carpeta personal del otro equipo; `~/…` también vale (el agente la expande: SSH no lo hace porque la ruta viaja dentro del protocolo).
- Un fichero local llamado `a:b` se escribe `./a:b`. Si la ruta existe tal cual en local, nunca se trata como remota. En Windows, `C:\…` es una unidad.
- Destino, como en `copyza cp`: si acaba en `/`, hay varios orígenes o es una carpeta que existe allí, cada origen va **dentro**; si no, el único origen se copia **como** el destino.
- Valen `--si-existe`, `--no-saltar-identicos`, `--verificar` (`ninguna` = no releer del disco; el hash de lo recibido se comprueba igual), `--sin-metadatos` y `--seguir-enlaces`. Aún no: `mv` entre equipos, `--simular`, `--manifiesto`, `--json`, `--limite` (salen con código 2 y lo dicen). De un remoto a otro remoto, tampoco.
- Si se corta (wifi, portátil que se duerme, Ctrl+C), **se vuelve a lanzar la misma orden**: lo terminado no se toca y lo recibido de los ficheros a medias no se vuelve a enviar (§7).

Códigos de salida, los de `copyza cp`: 0 bien, 1 con fallos, 4 si la conexión no se pudo abrir o se cortó, 5 si se saltaron ficheros que existían distintos.

## 2. Piezas

```
copyza cp (cliente)                                  otro equipo
 ┌──────────────────────────┐    ssh usuario@host    ┌─────────────────────────────┐
 │ remoto.rs (CLI)          │  copyza agent --servir │ copyza agent --servir       │
 │  └ sesion::cliente ──────┼──── stdin/stdout ─────▶│  └ sesion::servir           │
 │      emisor o receptor   │   (Transporte::Proceso)│      receptor o emisor       │
 └──────────────────────────┘                        └─────────────────────────────┘
```

| Módulo | Hace |
|---|---|
| `transporte` | El trait `Transporte` (un `Flujo` = mitad de lectura + mitad de escritura, bloqueantes) y sus implementaciones: `Proceso` (hijo por tuberías: SSH o el agente local), `Estandar` (stdin/stdout, el agente), `Memoria` (tubos acotados para las pruebas), y los envoltorios `Cortador` y `Corruptor` para simular cortes y bytes dañados. |
| `trama` | El troceado en mensajes: preámbulo, longitud, tipo, cuerpo y suma (§4.1). |
| `codec` | Codificación de los cuerpos: varints, cadenas con longitud, lectura que ignora lo que sobra (§4.2). |
| `mensaje` | Los mensajes, la versión y las capacidades. |
| `sesion` | Saludo, petición `ABRIR` y reparto de papeles. |
| `emisor` | Escanea, hashea, anuncia el manifiesto y envía paquetes y trozos (§5). |
| `receptor` | Decide qué necesita, escribe con las garantías de la copia local y confirma (§5, §7). |
| `compresion` | zstd con salto por extensión y muestra (§6). |
| `diario_red` | Diario del receptor en redb para reanudar (§7). |
| `rutas` | Rutas en el protocolo, validación contra rutas maliciosas y especificaciones `usuario@host:ruta`. |

**Sin async ni tokio.** El motor es de hilos bloqueantes (decidido en la Fase 2) y el transporte también: una tubería o un socket bloqueante en su hilo da el mismo rendimiento con un orden de magnitud menos de dependencias. QUIC (§11) traerá su propio bucle de eventos en un hilo y presentará cada flujo como un `Read`/`Write` bloqueante, así que el resto no cambia.

**Origen o destino remoto, mismo código.** El agente puede ser receptor (`cp local remoto`) o emisor (`cp remoto local`); el cliente hace el papel contrario. `ABRIR` dice qué papel toca.

## 3. El agente y SSH

- El cliente lanza `ssh [opciones de --ssh] host <copyza-remoto> agent --servir` con stdin y stdout en tuberías y stderr heredado: las preguntas de SSH (contraseña, huella del host) y sus errores se ven como siempre. No se toca la configuración de SSH del usuario: claves, `~/.ssh/config`, `ProxyJump`, multiplexado… todo sigue valiendo.
- **Por qué SSH primero**: lo tiene cualquier NAS y servidor, ya está autenticado y cifrado, y es lo que la gente usa con rsync. QUIC con emparejamiento (§11-§12) es para los equipos de casa sin SSH configurado.
- El agente solo escribe el protocolo en stdout. Si lo que llega no empieza por el preámbulo (un `echo` en `.bashrc`, «copyza: command not found»), el cliente lo dice con la línea que llegó (`ErrorRed::NoEsCopyza`).
- `copyza agent` sin `--servir`, o con la salida en una terminal, sale con código 2 y explica para qué es.
- `--agente-local` (oculta) lanza `copyza agent --servir` aquí mismo por tuberías, sin SSH: es lo que usan las pruebas de la CLI y las comparativas.

## 4. Protocolo

### 4.1 Tramas

```
preámbulo (una vez por lado):  89 'C' 'P' 'Z' 0D 0A 1A 0A
trama:  u32 LE longitud (1 + cuerpo) │ u8 tipo │ cuerpo │ u32 LE suma
```

- **Suma**: los 32 bits bajos de `xxh3_64_with_seed(cuerpo, tipo)`. Detecta errores (un byte cambiado en una tubería, una longitud mal leída, un fallo del programa) en la trama, antes de que lleguen a un fichero. No es seguridad: eso lo da el transporte (SSH, QUIC con TLS). xxh3 ya estaba en el árbol (copyza-core) y va a decenas de GB/s.
- **Longitud máxima**: 16 MiB. Una longitud imposible es `TramaDanada`, no una reserva de 4 GiB.
- **Preámbulo** al estilo de PNG: detecta que al otro lado no hay Copyza y las tuberías que cambian los saltos de línea.

### 4.2 Codificación de los cuerpos: propia, sin serde

Se miró qué había en el árbol de dependencias: **serde_json** (texto: un manifiesto de 100 000 entradas con huellas en hexadecimal pesa el doble y cuesta analizarlo) y **bincode 2.0.1** (lo trae Slint, solo en la interfaz; el proyecto bincode se abandonó en 2025 y RustSec lo marca sin mantener). Ninguno compensa, así que la codificación es propia y pequeña (`codec.rs`, ~150 líneas):

- Enteros sin signo en LEB128; con signo, zigzag + LEB128; bytes y cadenas con su longitud delante; huellas de 32 bytes tal cual.
- El lector **no exige llegar al final**: un mensaje crece añadiendo campos al final y una versión vieja los ignora.
- Ningún valor leído se usa sin acotar (`var_hasta`): una trama dañada o maliciosa no hace reservar memoria sin límite ni entra en pánico (probado con todos los cortes posibles de un cuerpo).

### 4.3 Versión y capacidades

- `SALUDO { version_min, version_max, capacidades: u64, programa }`. Cada lado manda el suyo nada más abrir; se usa la versión más alta común y la **intersección** de capacidades. Sin versión común, los dos cierran con `VersionIncompatible` («actualiza copyza en los dos equipos»).
- Capacidades de la versión 1: `ZSTD`, `DEDUPLICACION`, `REANUDACION`, `PAQUETES`. Reservadas para lo que viene: `DELTA` (§10), `VARIOS_FLUJOS` (§11), `DICCIONARIOS` (Fase 6). Un lado que no conoce un bit no lo anuncia, así que lo nuevo se activa solo cuando los dos lo entienden, sin subir la versión.
- **Tipos de mensaje desconocidos**: de `0x80` en adelante son opcionales y se ignoran; por debajo, error de protocolo. Así se pueden añadir mensajes informativos (métricas para la Fase 6) sin romper a nadie.
- La **versión** solo sube si cambia el significado de algo que ya existe.

### 4.4 Mensajes (versión 1)

| Tipo | Nombre | Sentido | Cuerpo |
|---|---|---|---|
| 0x01 | `SALUDO` | ambos | versión mín/máx, capacidades, programa |
| 0x02 | `ABRIR` | cliente → agente | id de la transferencia y papel del agente: receptor (destino, nº de orígenes, «dentro», opciones de escritura) o emisor (orígenes, compresión, enlaces) |
| 0x03 | `LISTO` | agente → cliente | vacío (o `ERROR`: origen que no existe, destino imposible) |
| 0x10 | `MANIFIESTO` | E → R | hasta 1000 entradas: id, ruta, tamaño, fecha (s, ns), permisos, clase (fichero con BLAKE3, carpeta, enlace con objetivo) |
| 0x11 | `FIN_MANIFIESTO` | E → R, y R → E de eco | vacío. El eco dice «todas las respuestas ya salieron» |
| 0x12 | `RESPUESTA` | R → E | por entrada: `Datos { desde }`, `Nada { ya_esta \| creada \| saltada \| copiada_en_destino }`, `Duplicado { de }` o `Fallida { mensaje }` |
| 0x20 | `DATOS` | E → R | piezas `(id, desplazamiento, longitud)`, compresión, longitud sin comprimir, cuerpo |
| 0x21 | `FIN_DATOS` | E → R | vacío: no habrá más datos |
| 0x22 | `ABANDONO` | E → R | id y motivo: el emisor no puede enviar algo pedido (no se puede leer, cambió de tamaño). Va en orden con los datos |
| 0x30 | `CONFIRMACION` | R → E | por fichero terminado: `Hecho` o `Fallido { reintentable, mensaje }` |
| 0x31 | `RESUMEN` | R → E | ficheros y bytes escritos, fallidos. Último mensaje |
| 0x7F | `ERROR` | ambos | texto y `reanudable` (u8: la causa fue un corte, volver a lanzar la orden lo termina); después se cierra |

Conversación típica:

```
E: MANIFIESTO(0..999)  MANIFIESTO(1000..1999) … FIN_MANIFIESTO
R:        RESPUESTA(0..999)     RESPUESTA(1000..1999) … FIN_MANIFIESTO(eco)
E:     DATOS DATOS DATOS …                                (en cuanto llega cada respuesta)
R:                 CONFIRMACION  CONFIRMACION …
E: (todo confirmado y eco recibido) FIN_DATOS
R:                                              RESUMEN
```

Todo va en tubería: el emisor no espera al final del manifiesto para empezar a enviar, ni a las confirmaciones para seguir.

## 5. Emisor y receptor

### 5.1 Emisor (hilos)

| Hilo | Hace |
|---|---|
| Escáner | Recorre los orígenes (carpetas antes que su contenido, nombres ordenados), hashea cada fichero con BLAKE3 y anuncia el manifiesto en partes. Los ficheros de menos de 1 MiB los lee enteros una vez: hash y, si caben en 64 MiB de caché, se guardan para enviarlos sin volver a leerlos. |
| Lector de respuestas | El hilo que llama a `enviar`. Convierte cada `Datos { desde }` en un trabajo, cuenta lo resuelto, reintenta lo fallido reintentable (2 intentos) y manda `FIN_DATOS` cuando no queda nada pendiente. **Nunca se bloquea** (su canal de trabajos no está acotado): si se bloqueara, el receptor se bloquearía al confirmar y con él la conexión. |
| Productor | Paquetes de pequeños y trozos de grandes (§5.3). |
| Compresores | 1-4 hilos (la mitad de los núcleos) con un contexto zstd cada uno. Sin compresión, no hay. |
| Escritor | El único que escribe en el transporte. Los datos llevan número de secuencia y los reordena (los compresores terminan en cualquier orden); el resto sale tal cual. Vacía el buffer cuando no hay nada más en cola. |

**Hash antes de anunciar.** Para deduplicar en el destino hace falta la huella antes de enviar. Cuesta leer dos veces los ficheros grandes (los pequeños, no: caché); con BLAKE3 a varios GB/s y la caché de páginas, en una red de casa (110 MB/s en gigabit, 30-80 en wifi) no se nota. En la Fase 6 la caché de huellas por `(ruta, tamaño, fecha)` lo ahorrará del todo.

### 5.2 Receptor (hilos)

| Hilo | Hace |
|---|---|
| Principal | Lee las tramas. Por cada parte del manifiesto decide qué necesita de cada entrada (§5.4) y responde. Escribe los datos en los temporales, en orden. |
| Finalizadores ×4 | Fichero completo: `fsync` (si el volumen no se sincroniza en grupo), relectura **sin caché** con `Backend::leer_lote` de copyza-io y BLAKE3 contra la huella del manifiesto, fecha y permisos sobre el temporal. También las copias dentro del destino (deduplicación) con `Backend::copiar_lote` en modo clonar (CoW si se puede). |
| Diario | Agrupa lo terminado (250 ms o 4 096 si el volumen admite `syncfs`; si no, 50 ms o 256): sincronización del volumen (`syncfs`, como la «sincronización agrupada» de la copia local; si falla, `fsync` fichero a fichero y lo que no se pueda sincronizar no se renombra), renombrado atómico al nombre final (`Reemplazo::No` salvo política), un segundo `syncfs` (o `fsync` de cada carpeta) para que los renombrados sean duraderos, anotación en redb y `CONFIRMACION`. |

### 5.3 Paquetes y trozos

- **Pequeños** (< 1 MiB, enviados desde el principio): enteros dentro de paquetes de hasta **4 MiB** o 4096 piezas. Un paquete sale cuando se llena o cuando no hay más trabajo a la vista (la cola de trabajos vacía), para no retrasar los últimos. Hay dos paquetes abiertos: el de lo que se intenta comprimir y el de lo que ya va comprimido (§6), para no gastar CPU comprimiendo fotos mezcladas con texto.
- **Grandes**: trozos de **2 MiB**, cada uno su mensaje. Es también la granularidad de la reanudación.
- **Por qué empaquetar**: con un mensaje por fichero, 100 000 ficheros de 4 KiB serían 100 000 viajes y cabeceras; en un paquete van ~1000 por mensaje, el transporte va siempre lleno y zstd comprime mejor (más contexto). Es lo que hace que muchos ficheros pequeños vayan mucho más rápido que por una carpeta de red (SMB hace varias idas y vueltas por fichero: abrir, escribir, fechas, cerrar).
- Un fichero que no se puede leer o que cambió de tamaño entre el hash y el envío se **abandona** (`ABANDONO`); si cambió sin cambiar de tamaño, la verificación del receptor lo detecta y se reintenta una vez.

### 5.4 Qué necesita el receptor de cada fichero

En orden:

1. **Ruta segura**: solo componentes normales; `..`, rutas absolutas, componentes vacíos, NUL o `\` en Windows → `Fallida`. Un emisor malicioso (el agente remoto, cuando el origen es remoto) no puede escribir fuera del destino.
2. **Ya está**: el destino existe con el mismo tamaño y (el diario dice `hecho` con esa huella, o su BLAKE3 coincide) → `Nada(ya_esta)`.
3. **Existe y es distinto**: la política (`saltar`, `reemplazar`, `mas-nuevo`, `ambos` → «foto (1).jpg»).
4. **A medias de antes**: el diario dice `parcial` con la misma huella y tamaño, y el temporal tiene al menos lo anotado → `Datos { desde: recibido }` (§7).
5. **Deduplicación** (§8): el mismo contenido en esta transferencia o ya en el destino → `Duplicado`.
6. Si no, `Datos { desde: 0 }`.

## 6. Compresión

- **zstd**, la libzstd de C por el crate `zstd` 0.13 (MIT/Apache, la librería BSD). Por qué no `ruzstd` (Rust puro): su compresor solo tiene niveles rápidos y va varias veces más lento; y la Fase 6 necesitará los diccionarios entrenados de la librería oficial. Coste: compila C con `cc`, que ya estaba en el árbol.
- **Nivel por defecto: 3.** zstd-3 va a cientos de MB/s por núcleo, por encima de una red gigabit, y con 1-4 hilos no limita. La Fase 6 lo ajustará según el cuello de botella medido (subir con wifi lenta, bajar o quitar con 10 GbE).
- **Salto por tipo**: extensiones que ya van comprimidas (jpg, png, heic, mp4, mkv, mp3, zip, gz, zst, 7z, docx, pdf…) no se intentan.
- **Muestra**: de lo demás se comprimen los primeros 64 KiB al nivel 1; si no bajan al menos un 10 %, no se comprime. En los ficheros grandes se repite cada 64 trozos (128 MiB): una imagen de disco tiene zonas vacías y zonas cifradas.
- **Comprobación final**: si un paquete comprimido no ahorra al menos un 3 %, se envía tal cual (el receptor no gasta en descomprimir).

## 7. Reanudación

Lo que se pide: si se corta la conexión, al relanzar no se reenvía lo confirmado. Cómo:

- **Identificador estable**: el cliente calcula `xxh3(orígenes absolutos, destino)`. La misma orden da el mismo identificador, que nombra el diario del receptor y los temporales (`.copyza-<id>-<xxh3(ruta)>.tmp`, el nombre de la copia local con el id de la transferencia como id de tarea).
- **Diario del receptor**: `<estado>/red/<id>.redb` (`~/.local/state/copyza/red` en Linux; junto a los diarios del motor en macOS y Windows; dentro de `--diarios` si se da). Por fichero: `parcial { huella, tamaño, recibido }` o `hecho { huella, tamaño }`.
- **Durante la transferencia**: cada 32 MiB recibidos de un fichero (o cada 2 s si va lento) se hace `fsync` del temporal y se anota `parcial`, en un hilo aparte para no parar la recepción (si el anterior aún no terminó, se salta esa vez). Al cortarse la conexión (fin del flujo, error de lectura, trama dañada) el receptor hace lo mismo con todos los ficheros abiertos antes de salir.
- **Al relanzar**: `Datos { desde: recibido }` si la huella y el tamaño coinciden y el temporal mide al menos eso. El receptor recorta el temporal a `recibido` (lo de después no está anotado y no es fiable) y sigue escribiendo; al final relee el fichero **entero** y lo verifica, así que un temporal tocado entre medias no pasa.
- Lo **terminado** se reconoce por el diario (`hecho` con la misma huella y tamaño) sin releerlo; sin diario, por tamaño y BLAKE3.
- **El diario solo ahorra trabajo**: si está roto o es de otra versión se empieza uno vacío; la verificación final no depende de él. Al terminar sin fallos se borra. Si otra copia lo tiene abierto (la misma orden dos veces), se sigue sin diario.
- Con un corte por `kill -9` del agente o del ordenador, lo anotado es lo de la última anotación (como mucho 32 MiB o 2 s por fichero se vuelven a enviar). Ctrl+C en el cliente o un corte de wifi cierran el flujo y el agente lo anota todo (el agente ignora Ctrl+C: sale cuando se cierra su entrada).
- Si el emisor se cae, el receptor ve el fin del flujo; si se cae el receptor, el emisor ve la tubería rota. Los dos salen con un error «reanudable» y la CLI dice que se vuelva a lanzar la orden.

## 8. Deduplicación

«No enviar lo que el destino ya tiene por hash»:

- **Mismo sitio**: §5.4 punto 2 (también al relanzar una copia terminada: la segunda vez no viaja nada).
- **Mismo contenido en esta transferencia** (copias de seguridad con ficheros repetidos): el primero viaja; los demás reciben `Duplicado { de: primero }` y el receptor los copia en el destino cuando el primero está hecho. Si el primero falla, los que esperaban se confirman como fallidos reintentables y el emisor los envía.
- **Mismo contenido en otra ruta del destino** (carpetas renombradas o movidas, una copia anterior en otra carpeta): el receptor indexa por tamaño, la primera vez que hace falta, los ficheros de ≥ 64 KiB de la carpeta de destino (como mucho 200 000) y hashea solo los candidatos del mismo tamaño, una vez cada uno. Si coincide, copia allí (`Duplicado { de: sí mismo }`).
- La copia dentro del destino usa el backend de copyza-io en modo clonar: en Btrfs, XFS, APFS o ReFS es instantánea. Se verifica como un fichero recibido (el de partida pudo cambiar) y, si no cuadra, se pide por la red.
- Se mide en el informe: «mismo contenido copiado allí, sin enviarlo».

## 9. Garantías y errores

- **Las de la copia local** (fase1 §3.1): un nombre final solo aparece por un renombrado atómico de un temporal completo, sincronizado, releído sin caché y con el BLAKE3 del origen. Verificado: los temporales se crean en la carpeta final y nunca se ve un fichero a medias.
- `--verificar=ninguna` no relee del disco, pero el BLAKE3 de lo recibido se calcula al escribirlo y se compara igual: lo que viaja por la red siempre se comprueba.
- **Errores de un fichero** (no se puede leer, no cabe, nombre inválido en el destino, verificación fallida dos veces) van en `CONFIRMACION` o `RESPUESTA`, no paran la copia y salen en el informe con su ruta. **Errores de la conexión** (corte, trama dañada, versión, protocolo) la paran; los de corte y trama son reanudables.
- Pruebas (`crates/copyza-net/tests/red.rs`): copia completa idéntica y sin temporales; la segunda vez no viaja nada; compresión y salto por extensión; deduplicación en la transferencia y contra el destino; conflictos; **corte** a los 40 B, 3 KB, 200 KB, 3, 13 y 23 MiB (nada a medias con nombre final, y al relanzar `datos enviados + reutilizado = total` y lo recibido del grande no se reenvía); **trama dañada** en cinco posiciones (el agente da `TramaDanada`, nada malo en el destino, y relanzar termina); **versión incompatible**; rutas maliciosas (`../`, absolutas, `a//b`); un «agente» que escribe texto; origen remoto y origen remoto inexistente. En la CLI (`crates/copyza-cli/tests/red.rs`), con el agente de verdad por tuberías: ida, vuelta, fichero como destino y **corte real** de la conexión con relanzamiento (la característica `pruebas` de copyza-net hace que `COPYZA_RED_CORTE=<bytes>` corte la escritura del cliente; no existe en el binario publicado).

## 10. Segunda mitad: delta por trozos definidos por el contenido

Para ficheros **modificados** (el destino tiene una versión anterior con la misma ruta y distinto hash): enviar solo lo que cambió, como rsync pero sin su coste de CPU en ficheros enormes.

- **Trozos definidos por el contenido** (FastCDC, Gear hash): cortes donde el hash rodante cumple una máscara; tamaño medio 64 KiB, mínimo 16 KiB, máximo 256 KiB. Una inserción al principio solo cambia uno o dos trozos (con bloques fijos cambiarían todos). Implementación propia (~150 líneas) o el crate `fastcdc` (MIT) si pasa cargo-deny; el Gear hash es una tabla de 256 u64 y un desplazamiento.
- **Protocolo** (capacidad `DELTA`, sin subir la versión):
  1. En `RESPUESTA`, una variante nueva `Delta { base }`: «tengo una versión anterior; manda tu lista de trozos».
  2. Mensaje `FIRMA` (E → R): la lista de trozos del origen `(longitud, BLAKE3 truncado a 16 bytes)`. Para 10 GiB son ~160 000 trozos y 3 MiB: el 0,03 %.
  3. Mensaje `PIDE` (R → E): los índices que el receptor no encuentra en la versión que tiene (la trocea él con el mismo algoritmo y busca por hash).
  4. `DATOS` con piezas de esos trozos; el receptor monta el temporal copiando de la versión anterior (`copy_file_range`/clonado de rangos si el sistema lo permite) y escribiendo lo nuevo. La verificación final con el BLAKE3 entero no cambia.
- **Cuándo**: solo con un destino distinto de ≥ 1 MiB; si más de la mitad de los trozos cambian, se manda entero (el receptor lo decide al ver la firma y responde con todos los índices).
- **Coste**: trocear lee el fichero en los dos lados; con BLAKE3 y Gear a varios GB/s es menos que la red. Las firmas se guardan en la caché de huellas de la Fase 6 por `(ruta, tamaño, fecha)`.

## 11. Segunda mitad: QUIC nativo con varios flujos

- **Crate**: `quinn` (MIT/Apache) con `rustls` y el proveedor de cripto `ring` o `aws-lc-rs` (el que menos pese en la comparación de tamaño). Quinn necesita tokio: va **dentro de copyza-net en un hilo propio** con un runtime `current_thread`, y cada flujo se expone como `Read`/`Write` bloqueantes con canales acotados (un `Transporte` más). El motor y el resto del protocolo siguen sin async.
- **Por qué QUIC**: cifrado, varios flujos sin bloqueo en cabeza de cola (un trozo perdido en wifi no para los demás), control de congestión moderno (BBR en quinn) y migración de conexión (el portátil cambia de wifi y la conexión sigue).
- **Varios flujos** (capacidad `VARIOS_FLUJOS`): el flujo 0 es el de control (saludo, manifiesto, respuestas, confirmaciones); los datos van por N flujos (4 por defecto; la Fase 6 lo ajusta). El escritor del emisor reparte las unidades entre flujos; los trozos de un mismo fichero van siempre por el mismo flujo (el receptor los necesita en orden para la reanudación por prefijo), y los ficheros se reparten por id. El receptor tiene un hilo lector por flujo que entrega al hilo principal.
- **Puerto**: UDP 47017 por defecto (configurable). Si el cortafuegos lo bloquea, se recurre a SSH si está configurado.
- El trait `Transporte` ya tiene `abrir_flujo()` para esto; sin QUIC devuelve `None` y todo va por el principal.

## 12. Segunda mitad: descubrimiento y emparejamiento

- **mDNS** con `mdns-sd` (Apache/MIT, sin dependencias de C): cada equipo con Copyza abierto (o con `copyza agent --escuchar`) anuncia `_copyza._udp.local` con su nombre, la huella de su clave y el puerto QUIC.
- **Identidad**: cada equipo genera una vez un par de claves Ed25519 y un certificado autofirmado (`rcgen`), guardados en `<datos>/copyza/identidad` con permisos 0600 (en Windows, DPAPI).
- **Emparejamiento con código** (como Bluetooth o LocalSend): el equipo A muestra un código de 6 dígitos; en B se escribe. Los dos hacen un intercambio con autenticación por contraseña (**SPAKE2**, crate `spake2`, BSD-3) sobre el código, que no se puede adivinar fuera de línea, y con la clave acordada se autentican las huellas de los certificados. Cada lado **fija** (pin) la huella del otro en `<config>/copyza/equipos.json`.
- **Conexiones posteriores**: TLS mutuo en QUIC con verificación de la huella fijada (sin autoridades de certificación). Una huella distinta es un error que se enseña («la identidad de “sobremesa” cambió»), nunca se acepta sola.
- **Permisos**: cada equipo emparejado tiene una lista de carpetas en las que puede escribir y de las que puede leer (por defecto, solo la carpeta «Recibido de Copyza»); el agente lo comprueba en `ABRIR`.
- CLI: `copyza equipos` (listar, emparejar, olvidar) y rutas `sobremesa:Fotos` con el nombre del equipo emparejado en lugar de `host:`.

## 13. Segunda mitad: equipos en la interfaz

Con **bocetos antes de programar** (regla del proyecto): enseñar opciones y esperar elección.

- «Nueva copia» → selector de destino con una sección «Equipos de casa»: los emparejados (en línea/desconectado por mDNS) y «Emparejar otro…».
- La copia por red aparece como cualquier otra tarea; en el nivel 2, el cuello de botella dice «red» y se ve el ahorro: «4,1 GB sin enviar: 3,2 por deduplicación, 0,9 por compresión».
- Los eventos del motor (`progreso`, `fin`) se generan desde `Progreso` e `Informe` de copyza-net, para que la GUI y `--json` los consuman igual que en local.

## 14. Lo que queda fuera de la primera mitad

- `mv` entre equipos, `--simular`, `--manifiesto`, `--json` y `--limite` con extremos remotos.
- Atributos extendidos, ACL y flujos alternativos en el destino remoto (sí fecha y permisos). Las fechas de las carpetas en Windows.
- Reanudar a mitad de un fichero tras `kill -9` del agente pierde como mucho los últimos 32 MiB o 2 s de ese fichero.
- La comparación existente en el destino se hashea en el hilo principal del receptor: con ficheros grandes ya presentes frena un poco el inicio. Pasará a los finalizadores cuando se mida que importa.
