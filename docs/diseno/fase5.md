# Fase 5: red entre equipos de casa

Copiar entre los equipos de casa (portátil, sobremesa, NAS, un servidor) sin pasar por una carpeta compartida, con la misma garantía que en local: lo que aparece con su nombre en el destino está entero y verificado con BLAKE3. Esta fase llega en dos mitades:

- **Primera mitad (hecha)**: el agente `copyza agent` por stdio con destinos SSH como rsync, el protocolo, el empaquetado de ficheros pequeños, la compresión zstd con salto por tipo, la deduplicación por hash y la reanudación por trozo.
- **Segunda mitad (hecha, §10-§13)**: delta por trozos definidos por el contenido, QUIC nativo con varios flujos, descubrimiento mDNS con emparejamiento por código y clave fijada, y los equipos emparejados como destinos en la interfaz. Lo que se cambió respecto al diseño previo, con sus razones, está en cada sección; lo que falta, en §14.

Código: `crates/copyza-net`, `crates/copyza-cli/src/remoto.rs` y `crates/copyza-cli/src/equipos.rs`. Pruebas: `crates/copyza-net/tests/red.rs`, `delta_y_flujos.rs` (en memoria) y `quic.rs` (por 127.0.0.1), y `crates/copyza-cli/tests/red.rs` (el agente de verdad por tuberías) y `equipos.rs` (dos equipos emparejados por QUIC).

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

**Sin async fuera de QUIC.** El motor es de hilos bloqueantes (decidido en la Fase 2) y el transporte también: una tubería o un socket bloqueante en su hilo da el mismo rendimiento con un orden de magnitud menos de dependencias. QUIC (§11) trae su propio bucle de eventos (tokio) en un hilo y presenta cada flujo como un `Read`/`Write` bloqueante, así que el resto no cambia.

Módulos de la segunda mitad: `cdc` (trozos por contenido, §10), `quic` (transporte QUIC y verificación por huella, §11), `equipos` (identidad y `equipos.json`, §12.2), `emparejar` (§12.3) y `descubrir` (mDNS, §12.5).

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
- Capacidades de la versión 1: `ZSTD`, `DEDUPLICACION`, `REANUDACION`, `PAQUETES`, `DELTA` (§10) y `VARIOS_FLUJOS` (§11; solo se anuncia si el transporte tiene varios flujos, es decir, QUIC). Reservada: `DICCIONARIOS` (Fase 6). Un lado que no conoce un bit no lo anuncia, así que lo nuevo se activa solo cuando los dos lo entienden, sin subir la versión.
- **Tipos de mensaje desconocidos**: de `0x80` en adelante son opcionales y se ignoran; por debajo, error de protocolo. Así se pueden añadir mensajes informativos (métricas para la Fase 6) sin romper a nadie.
- La **versión** solo sube si cambia el significado de algo que ya existe.

### 4.4 Mensajes (versión 1)

| Tipo | Nombre | Sentido | Cuerpo |
|---|---|---|---|
| 0x01 | `SALUDO` | ambos | versión mín/máx, capacidades, programa |
| 0x02 | `ABRIR` | cliente → agente | id de la transferencia y papel del agente: receptor (destino, nº de orígenes, «dentro», opciones de escritura) o emisor (orígenes, compresión, enlaces) |
| 0x03 | `LISTO` | agente → cliente | vacío (o `ERROR`: origen que no existe, destino imposible) |
| 0x04 | `FLUJO` | cliente → agente | índice del flujo de datos (1..N), primero de cada flujo extra (§11) |
| 0x10 | `MANIFIESTO` | E → R | hasta 1000 entradas: id, ruta, tamaño, fecha (s, ns), permisos, clase (fichero con BLAKE3, carpeta, enlace con objetivo) |
| 0x11 | `FIN_MANIFIESTO` | E → R, y R → E de eco | vacío. El eco dice «todas las respuestas ya salieron» |
| 0x12 | `RESPUESTA` | R → E | por entrada: `Datos { desde }`, `Nada { ya_esta \| creada \| saltada \| copiada_en_destino }`, `Duplicado { de }` o `Fallida { mensaje }` |
| 0x13 | `FIRMA` | E → R | trozos del fichero `(longitud, huella de 16 bytes)` para el delta (§10) |
| 0x14 | `PIDE` | R → E | rangos que faltan para el delta, o «todo» (§10) |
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

## 10. Delta por trozos definidos por el contenido (hecho)

Para ficheros **modificados** (el destino tiene una versión anterior con la misma ruta y otro hash): enviar solo lo que cambió, como rsync, pero con trozos definidos por el contenido.

- **FastCDC propio** (`cdc.rs`, ~150 líneas, sin dependencia nueva): Gear hash con una tabla de 256 u64 generada con splitmix64 (semilla fija `0x636f_7079_7a61`; un test fija dos valores para que nunca cambie, porque los dos lados tienen que cortar igual), máscara «pequeña» antes de 64 KiB y «grande» después (normalización de FastCDC). Mínimo 16 KiB, medio 64 KiB, máximo 256 KiB. Cada trozo se identifica por su BLAKE3 truncado a 16 bytes. Probado: una inserción al principio cambia como mucho dos trozos. El crate `fastcdc` no aportaba nada que compensara una dependencia.
- **Protocolo** (capacidad `DELTA`, sin subir la versión):
  1. `RESPUESTA` con `Necesita::Delta` (código 4): «tengo una versión anterior; manda tus trozos».
  2. `FIRMA` (0x13, E → R) por el flujo de control: `(longitud, huella de 16 bytes)` de cada trozo, en partes de hasta 100 000 trozos; la última lleva `ultima = 1`. Para 10 GiB son ~160 000 trozos y 3 MiB: el 0,03 %.
  3. El receptor trocea su versión, busca cada trozo por huella y arma un **plan**: segmentos que salen de la versión anterior (desplazamiento en ella) y segmentos que hay que recibir. Responde `PIDE` (0x14, R → E) con los rangos que faltan, ordenados y sin solaparse; `todo = 1` si conviene recibir el fichero entero.
  4. El emisor valida los rangos (ordenados, dentro del tamaño, como mucho 2²⁰) y envía esas piezas en `DATOS` como cualquier otro trozo. El receptor monta el temporal en orden: copia de la versión anterior lo que tiene (`rellenar`) y escribe lo recibido. **La verificación final no cambia**: BLAKE3 del temporal entero contra el del manifiesto y, si falla, se pide el fichero entero (reintento normal).
- **Cuándo**: destino existente de ≥ 1 MiB y distinto. Si lo que hay que recibir supera la mitad del fichero, `todo` (el plan no compensa). Si no falta nada (otra disposición de los mismos trozos), el fichero se monta sin datos de la red.
- **`--si-existe ambos`**: el destino nuevo es `nombre (2)`, pero la base del delta es el fichero original. **`--si-existe saltar`** nunca llega aquí (no se escribe).
- **Coste**: trocear lee el fichero en los dos lados (a varios GB/s con la caché caliente). La caché de firmas por `(ruta, tamaño, fecha)` queda para la Fase 6.
- El informe cuenta `bytes_delta` («no reenviado: ya estaba en la versión anterior»).
- Pruebas (`tests/delta_y_flujos.rs`): inserción y cambio en medio de 8 MiB (llega < 10 % y el resultado es idéntico, con 1 y con 3 flujos), todo cambiado (se envía entero), nada nuevo (se monta sin red), con `ambos`.

## 11. QUIC nativo con varios flujos (hecho)

- **Crates**: `quinn` 0.11 + `rustls` 0.23 con **ring** (no aws-lc-rs: necesita CMake y un compilador de C y pesa más; ring ya compila con `cc`), `rcgen` para el certificado y `tokio` con `rt`, `net`, `time` y `sync`. Todos MIT/Apache/ISC. **tokio solo en copyza-net y en el binario `copyza`**; copyza-app no lo enlaza (§13).
- **Reactor** (`quic.rs`): un hilo con un runtime `current_thread` que mueve sockets, temporizadores y cifrado. Cada flujo QUIC se presenta como `Read`/`Write` bloqueante: el hilo que lee o escribe llama a `Handle::block_on`, y el reactor, que está en `Runtime::block_on`, hace avanzar la E/S. Así el emisor y el receptor no cambian. Lo que en quinn arranca tareas (`connect`, `Incoming::accept`) se hace dentro del contexto del runtime; fuera, quinn entra en pánico (lo descubrió una prueba, con un volcado: §15).
- **Transporte**: `ConexionQuic` implementa `Transporte` con `varios_flujos() = true`, `abrir_flujo`/`aceptar_flujo` (flujos bidireccionales) y `cortador` (cierra la conexión: un escritor que falla despierta a todos los demás hilos).
- **Varios flujos** (capacidad `VARIOS_FLUJOS`, campo `flujos` al final de `ABRIR`, hasta 16): después de `LISTO`, el cliente abre N flujos más; cada uno empieza con el preámbulo y `FLUJO` (0x04, su índice 1..N, sin repetir). El flujo 0 lleva el control (manifiesto, respuestas, firmas, confirmaciones). **Todo lo de un fichero va por el flujo `1 + id % N`** (trozos y `ABANDONO`): el receptor los necesita en orden para la reanudación por prefijo y para el plan del delta. Los paquetes de pequeños se reparten por turno. El emisor tiene un escritor por flujo; el receptor, un hilo por flujo con su propia `Escritura` (temporal, hash, descompresor) y un lector del flujo de control que entrega por un canal.
- **Cierre ordenado** (`Transporte::despedirse`): en QUIC, cerrar la conexión descarta lo que no se haya entregado. Quien envía lo último (el receptor con `RESUMEN`, o quien manda un `ERROR`) espera hasta 5 s a que el otro, que ya lo leyó, cierre; el otro cierra en cuanto lo lee. Con tuberías no hace nada.
- **Parámetros**: TLS 1.3 solo; ventanas de 16 MiB por flujo y 64 MiB por conexión (que un flujo no se pare esperando permiso en el bucle local o en 10 GbE); 30 s sin nada = conexión muerta; latido cada 5 s (wifi callada, NAT); como mucho 18 flujos bidireccionales y ninguno unidireccional; 16 saludos a medias como mucho en el servidor.
- **Puerto**: UDP 47017 el agente, 47018 el emparejamiento (configurables; `puerto` en `equipos.json`).
- **Medida** (bucle local, [benchmarks.md](../benchmarks.md#copia-por-red-fase-5-segunda-mitad)): QUIC con 4 flujos va como las tuberías o mejor; con ficheros grandes, el techo de un hilo (148 MB/s) se pasa en cuanto hay varios ficheros en flujos distintos. Un fichero solo sigue yendo por un flujo (ver §14).

## 12. Equipos: identidad, emparejamiento y descubrimiento (hecho)

### 12.1 Qué se protege y de quién (modelo de amenazas)

Se protege **la red de casa**: wifi compartida, un invitado, un aparato comprometido en la LAN, o alguien en medio (ARP, un punto de acceso falso). No se protege de quien ya controla uno de los dos equipos (puede leer la clave privada; la carpeta de configuración es del usuario y los ficheros van con 0600).

| Amenaza | Defensa |
|---|---|
| Escuchar lo que se copia | QUIC es TLS 1.3 siempre. **No hay modo sin cifrar** ni opción para desactivarlo. |
| Un aparato de la LAN que se conecta al agente y lee o escribe | El servidor **exige certificado de cliente** y solo acepta las huellas de `equipos.json` (se relee en cada saludo: olvidar vale para la siguiente conexión). Un desconocido no pasa del saludo TLS: no llega a abrir un flujo ni a enviar una trama. |
| Suplantar a un equipo emparejado (otra máquina que se anuncia con su nombre, o la misma reinstalada) | El cliente solo acepta la huella fijada. Si cambia: «la identidad de «X» cambió: no es el equipo que se emparejó», nunca se acepta sola; se olvida y se vuelve a emparejar a propósito. |
| Alguien en medio al emparejar | Código de 6 cifras con compromiso previo (§12.3): acertar es 1 entre un millón por intento y no se puede preparar fuera de línea. Hay que confirmarlo **en los dos** equipos. |
| Un par emparejado (o comprometido) que pide rutas fuera de lo compartido | Rutas **confinadas a las carpetas compartidas** (§12.4): nada de `..`, rutas absolutas ni enlaces que saquen de ellas. |
| Agotar memoria antes de autenticar | Antes de fijar la huella, tramas de **4 KiB** como mucho (el emparejamiento); el agente no lee una trama hasta pasar el TLS mutuo. 16 saludos a medias y 8 conexiones a la vez como mucho. |
| Repetir una sesión grabada | Sin 0-RTT ni reanudación de sesiones TLS: cada conexión hace el saludo completo. |
| Un anuncio mDNS falso | El anuncio solo dice dónde buscar. Conectar exige la huella; uno falso da, como mucho, «no responde» o «la identidad cambió». |

Lo que no cubre: la clave privada está en claro en el disco del usuario (en Windows tampoco va con DPAPI todavía: §14), y el cifrado de QUIC con ring no es poscuántico (rustls 0.23.48 marca `ring::default_provider` como obsoleto por eso; el poscuántico solo está en aws-lc-rs). Para copias entre equipos de casa se acepta; si llega a ring, se cambia sin tocar el protocolo.

### 12.2 Identidad

- Cada equipo genera una vez un par Ed25519 y un certificado autofirmado (`rcgen`), en `<config>/identidad` (formato propio: cabecera `CPZID`, clave PKCS#8 y certificado DER) con permisos 0600 y escritura atómica. `<config>` es la carpeta de `ajustes.json`: `$XDG_CONFIG_HOME/copyza` o `~/.config/copyza` en Linux, `~/Library/Application Support/Copyza` en macOS, `%APPDATA%\Copyza` en Windows.
- **Huella** = BLAKE3 del certificado. Se enseña corta («a1b2-c3d4-e5f6-0718»).
- `equipos.json`: el nombre de este equipo (por defecto, el del sistema), el puerto del agente, las carpetas compartidas y los emparejados (`nombre`, `huella`, última `direccion`, `emparejado`). Se guarda de forma atómica con 0600. `copyza equipos lista` no crea la identidad: solo emparejar y el agente.

### 12.3 Emparejamiento con código (comparación, como Bluetooth)

El diseño previo pensaba en SPAKE2 («A enseña un código, en B se escribe»). Se cambió a **comparación de código con compromiso** (lo que hacen Bluetooth LE Secure Connections o Signal con sus números de seguridad): sin una dependencia criptográfica más, con las piezas que ya da TLS, y con la misma resistencia. Las dos personas ven el mismo código en las dos pantallas y lo confirman; nadie escribe nada.

```
B (inicia)                                         A (espera, ALPN copyza-emparejar/1)
  QUIC + TLS 1.3, certificados de los dos (aún sin fijar)
  HOLA {nombre_B, puerto_B, C = H(n_B)}   ─────▶
                                    ◀─────  NONCE {nombre_A, puerto_A, n_A}
  REVELA {n_B}                      ─────▶  A comprueba H(n_B) = C
  código = H(exportador TLS ‖ huella_A ‖ huella_B ‖ n_A ‖ n_B) mod 10⁶   («123 456»)
  CONFIRMA {sí/no}                  ─────▶
                                    ◀─────  CONFIRMA {sí/no}
  Cada uno fija la huella del otro solo si los dos dijeron que sí.
```

- **Por qué el compromiso**: quien está en medio hace dos sesiones TLS (una con cada uno) con exportadores distintos. Sin `C`, podría probar claves hasta que los dos códigos coincidieran. Con `C`, B fija `n_B` antes de ver nada de A, y A manda `n_A` antes de ver `n_B`: nadie elige el código. El **exportador TLS** (RFC 5705, 32 bytes, etiqueta `EXPORTER-copyza-emparejar`) ata el código a la sesión, y las huellas, a los certificados que se van a fijar.
- Los nonces son de 32 bytes del generador del sistema (el de ring). Tramas de 4 KiB como mucho. Confirmaciones por turnos (B primero) para que el último mensaje lo lea quien cierra.
- La espera (`--esperar`) solo se abre a propósito, en su propio puerto y ALPN, y se cierra al terminar. El agente que atiende copias nunca acepta emparejar.

### 12.4 Carpetas compartidas

- El agente que escucha solo lee y escribe dentro de sus **carpetas compartidas**: las de `equipos.json` o `--carpeta` (se puede repetir); sin ninguna, `~/Copyza` (se crea). Cada una se nombra por su último componente («Fotos», «Fotos (2)»…).
- Una ruta en `copyza://equipo/…` es `Carpeta/sub/…`; vacía, la primera carpeta. `ruta_en_raices`: rechaza `.`, `..`, NUL y `\` en Windows; nombre de carpeta desconocido = error que lista las que hay; después canonicaliza el antecesor más profundo que existe y comprueba que sigue dentro de la carpeta canonicalizada (un enlace simbólico que saque de ella se rechaza).
- Con el destino confinado, el receptor crea él mismo las carpetas de cada fichero y rechaza componentes que sean enlaces: un emisor malicioso que manda «e → /fuera» y luego «e/x» no escribe fuera. Con el origen confinado, el emisor no sigue enlaces aunque se pida.
- Pruebas: dentro y fuera de la carpeta, por nombre y subcarpeta, `../`, absolutas, carpeta desconocida, enlace hacia fuera (leer y escribir), emisor malicioso que crea el enlace; por QUIC y con la CLI.

### 12.5 Descubrimiento (mDNS)

- `mdns-sd` (Apache/MIT, sin C): el agente anuncia `_copyza._udp.local.` con su nombre, el puerto y `id` = 16 caracteres de su huella; la espera de emparejar se anuncia aparte con `emp=1`. `copyza cp … copyza://equipo/` busca 1,5 s el anuncio cuya `id` coincide con la huella fijada; si no lo ve, usa la última dirección conocida (y la recuerda cuando la ve).
- `COPYZA_SIN_MDNS=1` o `--sin-mdns` lo apagan. **Las pruebas no usan mDNS** (no se manda multidifusión a la red de casa): el descubrimiento se prueba con anuncios simulados (`descubrir::interpretar`) y la dirección explícita `copyza://equipo@127.0.0.1:PUERTO/`. La prueba con dos equipos de verdad es el caso 10 de [protocolo.md](../benchmarks/protocolo.md#10-equipos-emparejados-fase-5-pruebas-a-mano).

### 12.6 CLI

```sh
copyza equipos                                   # este equipo y los emparejados
copyza equipos lista --en-linea                  # … y cuáles se ven en la red
copyza equipos emparejar --esperar               # en un equipo
copyza equipos emparejar [IP[:PUERTO]|NOMBRE]    # en el otro: los dos enseñan el código
copyza equipos olvidar portatil
copyza agent --escuchar [PUERTO] [--carpeta DIR]… [--direccion IP] [--sin-mdns]
copyza cp Fotos copyza://sobremesa/              # a la carpeta compartida por defecto
copyza cp Fotos copyza://sobremesa/Copyza/2026/  # una subcarpeta
copyza cp copyza://sobremesa/Copyza/Fotos ~/     # desde el otro
copyza cp --flujos 8 Fotos copyza://sobremesa@192.168.1.20/
```

- `--maquina` (emparejar) y `--json` (lista) hablan en líneas JSON para la interfaz: `{"evento":"codigo","codigo":"123 456",…}`, y la confirmación llega por la entrada estándar («s» o «n»).
- Errores de seguridad (`ErrorRed::Seguridad`): no emparejado, identidad cambiada, rechazado. No se reintentan.
- Pruebas: `crates/copyza-net/tests/quic.rs` (por 127.0.0.1: copia con 4 flujos; **equipo no emparejado rechazado**; **clave cambiada** rechazada; **ruta fuera de la carpeta** rechazada; el código es el mismo en los dos y fija las huellas de verdad; **código que no se confirma** en uno u otro lado no empareja a nadie; **trama de 64 KiB antes de emparejar** rechazada) y `crates/copyza-cli/tests/equipos.rs` (dos «equipos» con HOME y XDG temporales: emparejar, copiar ida y vuelta, ruta fuera, un tercero sin emparejar, un tercero con el `equipos.json` de otro, olvidar sin reiniciar el agente; y sin confirmar no se empareja).

## 13. Equipos en la interfaz (hecho, mínimo)

El usuario pidió no detenerse a preguntar, así que no hubo bocetos: se usaron las piezas que ya había (`Ficha` de los favoritos, `CampoAjuste`, `Boton`, `AvisoEnLinea`, las secciones de Ajustes) sin rediseñar nada.

- **Nueva copia**: bajo los favoritos y recientes, una ficha «⇄ nombre» por equipo emparejado; atenuada si mDNS no lo ve ahora. Pulsarla pone `copyza://nombre/` de destino (se puede escribir una subcarpeta detrás).
- **Ajustes → Equipos**: este equipo con su huella corta, los emparejados (en línea o no, huella, dirección, «Olvidar») y emparejar: «Esperar» en uno, «Emparejar» en el otro (con la dirección opcional), el código grande y «Es el mismo» / «No coincide».
- **Sin tokio ni red en copyza-app**: todo pasa por el `copyza` que va junto a la aplicación (`copyza equipos … --json/--maquina` y `copyza cp`), en procesos aparte. Solo se usa el de al lado (o `COPYZA_CLI`), nunca uno cualquiera del PATH; sin él, la sección dice que falta.
- **La copia a un equipo** la hace `copyza cp` en otro proceso; el panel dice «Copiando a …» y luego el resumen o el error. **No sale como tarjeta en la cola** ni con gráfica: para eso el motor de la ventana tendría que hablar con copyza-net (§14).

## 14. Lo que queda fuera

- `mv` entre equipos, `--simular`, `--manifiesto`, `--json` y `--limite` con extremos remotos.
- La copia a un equipo como tarea de la cola de la ventana (progreso, cancelar, reanudar desde el registro). Hoy va por `copyza cp` aparte.
- Un fichero grande solo va por un flujo: varios ficheros grandes sí reparten, uno solo no pasa del techo de un hilo del receptor. Repartir los trozos de un fichero entre flujos exige escribir fuera de orden (ya se escribe por desplazamiento) y cambiar la reanudación por prefijo a reanudación por rangos.
- La identidad en Windows sin DPAPI; un nombre de equipo cambiado no se propaga a los ya emparejados (hay que volver a emparejar o editar `equipos.json`).
- La caché de firmas del delta y de huellas (Fase 6). Atributos extendidos, ACL y flujos alternativos en el destino remoto. Las fechas de las carpetas en Windows.
- Reanudar a mitad de un fichero tras `kill -9` del agente pierde como mucho los últimos 32 MiB o 2 s de ese fichero.
- Si el cortafuegos bloquea UDP, no hay plan B automático por SSH: se usa `usuario@host:` a mano.

## 15. Coste de las dependencias nuevas

- quinn, quinn-proto, quinn-udp, rustls, ring, rcgen, tokio (rt/net/time/sync), mdns-sd, flume y sus dependencias: unas 40 crates más en Cargo.lock. Todas con licencias admitidas por `deny.toml` (MIT, Apache-2.0, ISC; ring es «Apache-2.0 AND ISC»).
- ring compila C y ensamblador con `cc` (ya estaba en el árbol por zstd). Compilación release de copyza-cli desde limpio, con 4 trabajos: unos 3 min.
- Un volcado de memoria (SIGABRT) durante el desarrollo: quinn entra en pánico si `connect` se llama fuera del runtime de tokio, y su `Drop` vuelve a entrar en pánico al envenenarse un mutex (pánico en un destructor = aborto). Se corrigió entrando en el runtime antes de esas llamadas; las pruebas lo cubren.
