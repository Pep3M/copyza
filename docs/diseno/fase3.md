# Diseño de la Fase 3: interfaz y comodidad

Documento de trabajo de la Fase 3 ([PLAN](../PLAN.md) §3). Parte de lo que dejó la Fase 2 (motor completo detrás de `Motor`/`Tarea`/`Mando`/`Evento`, colas por disco entre tareas y procesos) y del [spike de interfaz](../investigacion/05-spike-interfaz.md), que eligió **Slint**. Fija cómo se conecta la interfaz con el motor, qué le falta a la API del motor, cómo se prueba sin pantalla y cómo se reparte en paquetes que pueden avanzar en paralelo sin pisarse (como §9 de [fase1](fase1.md) y §5 de [fase2](fase2.md)).

Siguen valiendo las reglas de §1 de [fase1](fase1.md): cada paquete edita solo sus ficheros (§7.1), las dependencias nuevas se declaran todas en `[workspace.dependencies]` de una vez (aquí lo hace el paquete A el primer día), `unsafe` solo en copyza-io y con `// SAFETY:`, y todo en español. **La interfaz no puede debilitar las garantías del motor**: la batería de integridad (`--ignored`) sigue pasando y nada de lo que hace la interfaz salta el diario ni la verificación.

## 1. Objetivos medibles

Salen del §2 del plan («arranque de la ventana < 200 ms; memoria en reposo < 60 MB»), de los principios de [PRODUCTO](../PRODUCTO.md) y de las cifras del spike (Slint 1.19.1, FemtoVG, Linux con Wayland: 178-200 ms en caliente, 55 MiB de PSS en reposo, 3,7 % de CPU a 20 Hz, latencia evento → fotograma p99 2,5 ms). Se miden igual que en el spike (`spikes/medir.py`, adaptado en el paquete L) y en la misma máquina; Windows y macOS, con el protocolo de §8.3.

| Objetivo | Medida | Meta |
|---|---|---|
| **Arranque** | Del `exec` al primer fotograma de la ventana real (no la del spike), mediana de 10 | En caliente ≤ 200 ms (meta 150 ms); en frío ≤ 400 ms. Lo mismo en Windows y macOS con el protocolo |
| **Memoria** | PSS de todo el proceso, mediana de 3 sesiones | En reposo (ventana abierta, sin copias) < 60 MB; una copia en curso con el nivel 2 abierto < 70 MB; 10 tareas a la vez < 80 MB; tras 100 copias seguidas, la de reposo no crece más de 5 MB |
| **CPU de la interfaz** | `utime + stime` del hilo de la interfaz (y del puente, §2.3) durante 10 s de copia | Nivel 1: ≤ 2 % de un núcleo; nivel 2 con gráfico: ≤ 4 %; ventana oculta o en la bandeja: ≤ 0,3 %; sin copias: 0,0 % (ningún temporizador vivo) |
| **El motor no pierde** | Misma copia desde la GUI y desde la CLI, mediana de 5 intercaladas | ≥ 98 % de la velocidad de la CLI en `pequenos` y en `grandes` |
| **Fluidez** | *Rendering notifier* de Slint, como en el spike | Latencia evento → fotograma p99 ≤ 20 ms; ningún fotograma tarda más de 100 ms durante una copia (nada bloquea el hilo de la interfaz); intervalo entre fotogramas p99 ≤ 1,2 veces el periodo de refresco elegido |
| **Respuesta** | Del clic al evento `estado` | Pausar o cancelar se ven en ≤ 100 ms; la cancelación termina en ≤ 1 s (fase1 §8) |
| **Tiempo restante** | Trazas grabadas con `copyza cp --json` y reproducidas (§3.1) | Ver criterios del paquete B |
| **Accesibilidad** | Tests sin pantalla (§5) y revisión con lector de pantalla | Todo elemento interactivo con rol y nombre accesibles; todo el flujo con teclado; contraste ≥ 4,5:1 en texto y ≥ 3:1 en elementos gráficos, en claro y en oscuro; sin animaciones con «reducir movimiento»; probado con Orca, Narrador y VoiceOver |
| **Binario** | Release sin símbolos | ≤ 20 MiB (el spike, con dos renderizadores y todo, pesaba 18,5) |
| **Idiomas** | Test sobre los `.po` y el catálogo de Rust | Cero cadenas sin traducir al inglés |

## 2. Arquitectura de la interfaz

### 2.1 En proceso, sin servicio

**Decisión: la GUI enlaza copyza-core y ejecuta las tareas en su propio proceso.** No hay un servicio en segundo plano al que la GUI hable por IPC.

- **Lo que pediría un servicio ya está resuelto sin él.** Las copias de dos procesos (dos ventanas, la CLI y la GUI) se coordinan con los cerrojos por disco de `cola_discos.rs` (estado `en_cola`, fase2 §3.5), y la reanudación tras un corte la da el diario, que cualquier proceso puede abrir (`pendientes()`, `Motor::reanudar`).
- **Arranque y memoria.** Un servicio obliga a arrancar dos procesos (o a tener uno siempre vivo, que gasta memoria aunque no se copie nada) y a serializar cada evento por un socket. El spike ya mostró lo que cuesta serializar eventos entre procesos (Tauri: 18 % de CPU frente al 3,7 %).
- **Superficie.** Un servicio con IPC es un protocolo más que versionar, asegurar entre usuarios y reinstalar al actualizar, sin ganar nada en la Fase 3.
- **Lo que se pierde**: si se cierra la GUI a la fuerza, sus copias se paran (y se reanudan con el diario). Se compensa con la bandeja: cerrar la ventana no cierra el proceso mientras haya copias (§2.5).

Habrá **una sola instancia** por usuario (paquete G): si se lanza `copyza-app` otra vez (o, en la Fase 4, «Copiar con Copyza» desde el explorador), el proceso nuevo le pasa los argumentos al que ya corre y sale. No es por corrección (eso lo dan los cerrojos) sino para que haya un icono en la bandeja y una lista de copias.

### 2.2 Hilos

```
 hilo principal (Slint)          hilo «puente»                       hilos del motor (por tarea)
 ┌──────────────────────┐   ┌────────────────────────────┐   ┌─────────────────────────────────┐
 │ bucle de eventos     │◀──│ Select sobre los Receiver  │◀──│ coordinador, escáner,           │
 │ modelos de Slint     │   │ de todas las tareas        │   │ planificador, ejecutores,       │
 │ nunca hace E/S       │   │ EstadoTareas (copyza-vista)│   │ verificadores, diario           │
 │                      │   │ entrega cada tic (§2.3)    │   └─────────────────────────────────┘
 │ órdenes ─────────────┼──▶│ Mando (pausar, decidir…) ──┼──▶ (el Mando es Send + Clone: se llama
 └──────────┬───────────┘   └────────────────────────────┘     directamente desde la interfaz)
            │ trabajos lentos
            ▼
 hilo «servicios»: Motor::iniciar, vista previa, pendientes(), historial, exportar, expulsar, diálogos
```

- **Hilo principal**: el bucle de Slint (en macOS tiene que ser el principal). **Nunca hace E/S de ficheros**: ni `Motor::iniciar` (valida, crea el diario y puede tardar segundos en un disco de red), ni abrir el historial, ni leer diarios. Solo aplica cambios a los modelos y llama al `Mando`, que no bloquea (`Mutex` corto y `Condvar`).
- **Puente** (uno para todas las tareas, en copyza-vista): un `crossbeam_channel::Select` sobre los `Receiver<Evento>` de todas las tareas y un canal de control (añadir o quitar una tarea, cambiar la frecuencia). **Vacía siempre los canales** (el contrato de `Tarea::eventos` lo exige: si se llena, el motor espera) y pliega cada evento en `EstadoTareas`, un estado puro sin Slint. No toca la interfaz: entrega instantáneas (§2.3).
- **Servicios**: un hilo con una cola de trabajos (`Box<dyn FnOnce + Send>`) para todo lo lento; el resultado vuelve con `upgrade_in_event_loop`. Los diálogos de `rfd` van por su API asíncrona para no bloquear el bucle.
- **Motor**: los hilos de siempre, uno por etapa y tarea (fase1 §2.1). La interfaz no cambia nada de su contrapresión.

### 2.3 Canal de eventos y límite de refresco

El motor emite un `progreso` cada `intervalo_progreso_ms` (100 ms por defecto; la GUI no lo cambia) y descarta los que no caben en el canal (`try_send`); los eventos discretos (estado, conflicto, error, fin) no se pierden nunca. Encima de eso, el puente limita lo que llega al hilo de la interfaz:

1. **Plegado**: cada evento actualiza `EstadoTareas` y marca la tarea como cambiada. Los errores y conflictos se cuentan todos, pero en memoria solo se guardan los 1 000 primeros de cada tarea (el informe final los trae todos); así una copia con 100 000 errores no llena la memoria ni la lista.
2. **Tic**: cada 100 ms con la ventana visible, cada 1 s si está oculta o minimizada (solo se actualizan la bandeja y el título). Si no ha cambiado nada, no hay tic: en reposo no se despierta nadie.
3. **Urgentes**: un cambio de estado, un conflicto pendiente, un error nuevo o el fin se entregan sin esperar al tic.
4. **Una entrega en vuelo como mucho**: el puente deja la instantánea en un `Mutex` compartido y solo llama a `upgrade_in_event_loop` si la anterior ya se aplicó (un `AtomicBool`). Si la interfaz va lenta, las instantáneas se funden en lugar de encolarse: el hilo de la interfaz nunca recibe más de una por fotograma y el puente nunca espera a la interfaz.
5. **Lo que se pinta a cada ritmo**: la barra y el gráfico del nivel 2 se actualizan con cada tic (10 Hz; la barra se interpola con una animación de Slint de 100 ms, salvo con «reducir movimiento»). Las cifras que se leen (velocidad, tiempo restante, ficheros) cambian como mucho dos veces por segundo: a 10 Hz bailan y no se pueden leer. El gráfico solo se calcula con el nivel 2 abierto.
6. **Modelos de Slint**: un `VecModel` de tarjetas de tarea actualizado fila a fila (`set_row_data` solo en las que cambiaron), para no rehacer la disposición de toda la lista.

### 2.4 Varias tareas y colas por disco

- Cada copia es una `Tarea` del motor con su `Mando`. La ventana muestra **una lista de tarjetas**, una por tarea; con una sola copia, la ventana es la del spike.
- **Una ventana, no una por copia.** Cada ventana del sistema cuesta su superficie, su contexto de OpenGL y su primer fotograma (la mayor parte de los ~180 ms del arranque, según el spike). Con una lista, diez copias son diez filas. Las tarjetas se despliegan en sitio (niveles 0 a 3), como pide PRODUCTO («sin cambiar de ventana»).
- **Colas**: las decide el motor. Dentro de una tarea, por disco físico (fase2 §3.5); entre tareas y procesos, los cerrojos de HDD y USB, con el estado `en_cola`. La GUI no reordena ni retiene tareas: solo enseña `en_cola` y **qué disco espera** (campo nuevo, §2.6) y ofrece «pausar todas» y «cancelar todas».
- Las tareas sin terminar de una sesión anterior (`pendientes()`) salen al arrancar, después del primer fotograma, con «Reanudar» y «Descartar».

### 2.5 Ciclo de vida de la ventana y arranque

- `main` lee los ajustes (un JSON pequeño, < 1 ms), crea la ventana con el tema y el idioma y la muestra. **Todo lo demás espera al primer fotograma** (`Timer::single_shot(0)` tras el *rendering notifier*): el puente, `pendientes()`, la bandeja, las notificaciones, el historial y la instancia única. Así el arranque es el del spike más la fuente.
- Cerrar la ventana con copias en curso la oculta en la bandeja (y lo dice con una notificación la primera vez). Sin bandeja disponible (GNOME sin extensión de StatusNotifier), cerrar la minimiza. «Salir» con copias pide confirmación: las copias se cancelan y quedan reanudables.

### 2.6 Lo que le falta a la API del motor

Todo va en el paquete **B**, en copyza-core. Los campos nuevos son opcionales y no cambian `VERSION_EVENTOS` (fase1 §7.1).

1. **Tiempo restante estabilizado** (§3.1). Hoy `Muestreo` da `bytes_restantes / media_móvil(bytes/s)` tras 2 s y con el escaneo terminado. Falla en lo que más se copia: con ficheros pequeños el coste es por fichero, no por byte; un clonado o un renombrado mueve gigas en un instante; la verificación no cuenta; y salta en cuanto cambia la velocidad. Se sustituye por un estimador puro (`estimador.rs`) que alimenta el mismo `restante_s`, más `restante_minimo_s` mientras el escaneo no ha terminado («al menos 3 min»).
2. **Qué limita la copia** (§3.2): campo `limita: Option<Limitante>` en `Progreso`, con contadores de tiempo por etapa en el motor. Es una heurística provisional que la Fase 6 sustituirá por la detección del cuello de botella del optimizador, con el mismo campo.
3. **Vista previa** (§3.3): `Opciones::simular` ya escanea y planifica sin escribir y emite un `plan` por fichero. Falta un resumen agregado: evento nuevo `vista_previa` justo antes de `fin`, con qué se copia, qué se salta, qué choca y si cabe.
4. **Decisiones de conflictos**: falta `Decision::ReemplazarSiMasNuevo` (PRODUCTO la pide y `Resolucion` ya la tiene). «Recordar para esta copia» ya existe (`para_todos`, guardado en el diario); «recordar siempre» es de la interfaz (ajustes o perfil, paquete E).
5. **Estado `en_cola` con su motivo**: el evento `estado` gana `disco: Option<DiscoFisico>` con el disco que se espera, para poder decir «Esperando al disco USB (Kingston DataTraveler)».
6. **Avisos traducibles**: el aviso lleva un texto en español con cifras dentro (`caida_velocidad`). Se añade `datos: Option<DatosAviso>` con los valores (velocidades, bytes necesarios y libres) para que la interfaz componga la frase en su idioma. Los errores ya llevan `TipoError` y `CodigoSugerencia`, y la estrategia, `MotivoEstrategia`: la interfaz traduce desde los códigos, nunca desde el texto en español.
7. **`Deserialize` para `Evento` y `CuerpoEvento`**: hace falta para reproducir trazas grabadas con `--json` en los tests del estimador y de copyza-vista.
8. **Historial** (§3.4): módulo `historial.rs` en copyza-core; el coordinador anota cada tarea al terminar. Va en el motor y no en la GUI para que las copias de la CLI también aparezcan.
9. **Opcional (si sale barato): cambiar el límite y el modo discreto en marcha** (`Mando::limitar(Option<u64>)`, `Mando::discreto(bool)`). PRODUCTO no lo pide explícitamente, pero un interruptor «discreto» en la ventana de copia es natural. Si toca más que `limitador.rs` y `mando.rs`, se deja para la Fase 6.

## 3. Piezas del motor nuevas

### 3.1 Estimador del tiempo restante

`estimador.rs`, puro: `Estimador::muestra(t, &Entrada) -> Estimacion`, donde `Entrada` es un subconjunto de `Progreso` (bytes y ficheros hechos y totales, bytes verificados, `total_definitivo`, estado). Por eso se puede reproducir con trazas grabadas con `copyza cp --json`, sin el motor.

- **Modelo**: lo que queda se mide en **trabajo** (MiB equivalentes): `bytes por copiar · (1 + ρ) + bytes por volcar + ρ · bytes por verificar + κ · ficheros por terminar`, con ρ = 0,3 y κ = 0,02 fijos, y tarda `c · trabajo`, con `c` = tiempo activo / trabajo hecho sobre incrementos de 1 s con olvido exponencial (vida media de 40 s). Cuenta lo de verdad hecho: los bytes copiados (no los leídos), lo escrito que falta volcar al disco (`Dirty + Writeback` de `/proc/meminfo`, acotado por lo copiado y no sincronizado; solo en Linux), lo que falta releer al verificar y los ficheros copiados sin confirmar. Los clonados, renombrados y saltados no cuestan por byte: la parte de lo que falta que será copia de verdad se supone igual a la de lo hecho. La primera versión ajustaba `a · bytes + b · ficheros` por mínimos cuadrados, pero bytes y ficheros avanzan casi a la par y el ajuste no los separa (ver §7.B).
- **Tiempo que no cuenta**: los intervalos en `pausada`, `en_cola`, `sin_espacio` y `esperando_decisiones` no entran en el ajuste, y durante ellos no hay cuenta atrás (la interfaz enseña el estado en lugar del tiempo).
- **Estabilizado**: el valor publicado baja un segundo por segundo. Solo se corrige si la estimación nueva se aleja más de un 10 % durante 3 s seguidos (5 s si es menos de la mitad), y entonces se acerca a ella un 30 % por segundo, sin multiplicarse ni dividirse por más de 1,5 en un segundo. Nunca pasa de «2 min» a «3 h» en un tic.
- **Honesto**: no hay `restante_s` hasta tener 3 s de datos o el 2 % hecho, o si la dispersión del ajuste es alta (coeficiente de variación > 0,5). Una vez mostrado, no se esconde por una sola muestra mala (histéresis), para que no parpadee. Pero si el modelo pasa a decir **más del doble** de lo publicado (y al menos 10 s), el valor publicado ya se sabe falso por corto, y si dice menos de la cuarta parte (con lo publicado en 10 s o más; un clonado gigante a mitad), falso por largo: vuelve «calculando…» hasta que el modelo lleve 2 s dentro de un ±25 %, y entonces se publica lo que dice (decisión de 2026-12-22, §7.B). Mientras el escaneo sigue, `restante_minimo_s` da una cota inferior con lo ya conocido.
- **Redondeo para leer** (en copyza-vista, no en el motor): «unos segundos» por debajo de 10 s; de 5 en 5 s hasta 1 min; de 15 en 15 s hasta 5 min; minutos hasta 1 h; «1 h 20 min» después.

### 3.2 Qué limita la copia

Contadores atómicos nuevos en `Contexto` (relajados, como los demás): nanosegundos leyendo, escribiendo, hasheando, sincronizando, verificando y esperando al limitador. Cuestan dos `Instant::now()` por trozo y unos pocos por fichero pequeño (~20 ns cada uno frente a ~80 µs por fichero). Una función pura decide, con histéresis de 3 s:

| `Limitante` | Cuándo | Frase (es) |
|---|---|---|
| `escaneo` | El escáner no ha terminado y los ejecutores esperan trabajo | «Aún se están listando los ficheros» |
| `disco_origen` | Los ejecutores pasan la mayor parte del tiempo leyendo | «El disco de origen (HDD)» |
| `disco_destino` | La mayor parte, escribiendo o sincronizando | «El disco de destino (USB)» |
| `cpu` | La mayor parte, hasheando | «La CPU (cálculo del hash)» |
| `verificacion` | Cola de verificación llena y verificadores ocupados | «La verificación del destino» |
| `por_fichero` | Muchos ficheros por segundo y tamaño medio pequeño, con el tiempo en metadatos | «Muchos ficheros pequeños: manda el sistema de ficheros» (en Windows: «… o el antivirus») |
| `limite` / `discreto` | La espera al limitador domina | «El límite de velocidad que pusiste» / «Modo discreto: otro programa usa el disco» |
| `en_cola` | Estado `en_cola` | «Otra copia usa el mismo disco» |

La frase de la **estrategia** ya existe (evento `estrategia` con `accion`, `motivo` y clases de disco); la interfaz la compone en su idioma desde esos códigos y añade el paralelismo del evento `inicio` («Clonado instantáneo», «Lectura única con BLAKE3, 8 hilos: muchos ficheros pequeños»).

### 3.3 Vista previa

Con `simular`, el planificador ya cuenta acciones. Se añade `CuerpoEvento::VistaPrevia(ResumenVistaPrevia)`, emitido una vez antes de `fin`:

- `copiar`: ficheros y bytes por acción (clonar, en el núcleo, flujo, renombrar), y carpetas.
- `identicos`: los que se saltarían por idénticos. Por defecto, **probables** (mismo tamaño y fecha de modificación: no lee nada); con `Opciones::comparar_en_vista_previa`, confirmados por hash (lee los dos lados: caro, y la interfaz lo avisa).
- `conflictos`: los que existen y difieren, con lo que haría la política actual.
- `espacio`: bytes que ocupan sitio de verdad (un clonado o un renombrado en el mismo volumen no ocupan), libres en el destino y si caben.
- `problemas`: lo que fallaría en las comprobaciones previas (más de 4 GB hacia FAT32, nombres o rutas no válidos), que el planificador ya emite como errores al simular.

La interfaz guarda como mucho los 200 primeros `plan` de cada categoría para enseñarlos en listas; los totales salen del resumen. Al pulsar «Copiar», se lanza la tarea real desde cero: el plan no se reutiliza porque el disco puede haber cambiado entre medias.

**La vista previa es opcional y está desactivada por defecto** (botón «Vista previa» en la nueva copia y opción de los perfiles). Ponerla siempre contradice «arranca al instante»: la copia empieza antes de terminar de listar y la vista previa tiene que listarlo todo primero.

### 3.4 Historial

`historial.rs` en copyza-core: un redb aparte (`historial.redb`, junto a la carpeta de los diarios), con una entrada por tarea terminada (operación, orígenes, destino, inicio, duración, resultado, ficheros, bytes, verificados, el `Informe` con como mucho 1 000 errores y la versión de Copyza). Retención de 5 000 entradas (ajustable). API: `Historial::abrir`, `anotar`, `buscar(&Filtro)` (texto en rutas sin distinguir mayúsculas, fechas y resultado), `borrar`.

- **Varios procesos**: redb toma un cerrojo exclusivo mientras la base está abierta. Por eso nadie la deja abierta: se abre, se escribe o se lee y se cierra. Si está ocupada más de 2 s, la entrada se deja en `historial-pendiente-<tarea>.json` y la funde quien la abra después. La GUI carga el historial entero en memoria al abrir la vista (5 000 entradas son unos pocos MB) y busca ahí.
- **CLI**: `copyza historial [texto] [--json]`, para que todo lo que enseña la GUI se pueda pedir también desde la terminal (principio de ARQUITECTURA) y para probarlo sin pantalla.
- **Informe exportable**: JSON (informe, petición y entorno: versión, discos y sistema de ficheros) y texto legible en el idioma de la interfaz. Si la tarea calculó huellas (perfil con «generar manifiesto», que activa `eventos_por_fichero`), también el manifiesto `.blake3` con `copyza_hash::manifiesto`.

## 4. Diseño visual y de interacción

### 4.1 Sistema de diseño

- **Tipografía**: una sola familia, **Inter** (SIL OFL 1.1), con las cifras tabulares fijadas por defecto y recortada a latín (incluidos Latin Extended-A y la puntuación tipográfica) con el script del spike, que pasa a `crates/copyza-app/fuente/congelar_tnum.py`. Dos pesos (normal y seminegrita) en ficheros estáticos de ≤ 300 KB, embebidos en el binario. Slint 1.19 no deja activar `tnum`, así que es la única manera de que los números no bailen. Los nombres de fichero en otros alfabetos (CJK, árabe, emoji) caen en las fuentes del sistema.
- **Tokens** en un global de Slint `Tema` (`ui/tema.slint`): colores de superficie, texto, texto secundario, acento, éxito, aviso y error, en claro y en oscuro según el sistema (`Palette.color-scheme`) o forzados en los ajustes; escala de espaciado de 4 px; tres tamaños de texto y una cifra grande para el porcentaje; radios; duraciones de movimiento (100, 150 y 250 ms) que valen 0 con «reducir movimiento».
- **Movimiento que informa** (PRODUCTO, principio 3): la barra se interpola entre tics; el gráfico se desplaza con el tiempo; al desplegar un nivel, la altura se anima en 150 ms; un pulso suave en la tarjeta indica `en_cola`. Nada decorativo. Con «reducir movimiento» (ajuste propio y, si el sistema lo expone, su preferencia) todo es instantáneo.
- **Componentes base** (`ui/componentes/`): botón, botón de icono, barra de progreso, cifra (texto tabular con su unidad), tarjeta desplegable, gráfico de velocidad (`Path` como en el spike), lista virtual, campo de texto con ruta y aviso en línea. Cada uno trae su rol y su nombre accesibles de serie.

### 4.2 Ventana de copia y niveles

| Nivel | Qué enseña cada tarjeta (PRODUCTO, «Niveles de información») |
|---|---|
| 0 · Mínimo | Barra, tiempo restante, pausa y cancelar |
| 1 · Normal (por defecto) | + velocidad, ficheros x de y, fichero actual, estado de la verificación y avisos |
| 2 · Detallado | + gráfico de velocidad de los últimos 60 s, **qué limita**, estrategia con su frase, disco y sistema de ficheros de origen y destino, cola por disco |
| 3 · Motor | + colas internas, ejecutores y verificadores ocupados, sincronización pendiente, reparto del tiempo por etapa y «Exportar eventos (JSON)» con los últimos 10 000 eventos que guarda el puente |

El nivel por defecto se elige en los ajustes; cada tarjeta se despliega o se pliega por separado, con el ratón o con el teclado (Ctrl+1 a Ctrl+4 sobre la tarjeta con el foco). Sin copias, la ventana enseña la zona para soltar, los destinos favoritos y las copias pendientes de reanudar.

### 4.3 Conflictos y errores, sin bloquear

- En la GUI, la política por defecto para ficheros que difieren es **`preguntar`** (en la CLI sigue siendo `saltar`): el motor sigue con lo demás y los conflictos se acumulan. Los idénticos se siguen saltando sin preguntar.
- Un **panel lateral no modal** dentro de la tarjeta («3 conflictos, 2 errores») enseña cada conflicto con los datos de los dos lados (tamaño y fecha) y las decisiones saltar, reemplazar, reemplazar si es más nuevo y conservar ambos, cada una con «para este», «para todos los de esta copia» (`para_todos`) y «recordar siempre» (se guarda como política por defecto o del perfil activo). Los errores llevan su causa, su sugerencia traducida y «Reintentar los fallidos» (una tarea nueva solo con esos ficheros).
- Nunca sale un diálogo modal a mitad de copia. La tarea solo espera al usuario al final (`esperando_decisiones`), y entonces lo dice la tarjeta, la bandeja y una notificación.

### 4.4 Atajos de teclado

Ctrl en Windows y Linux, Cmd en macOS. Comprobado en el paquete F: en macOS el backend winit de Slint 1.19.1 entrega Cmd como `control` (y Control como `meta`), así que `@keys(Control + N)` ya es Cmd+N allí y `atajos.slint` no traduce nada.

| Atajo | Acción |
|---|---|
| Ctrl+N | Nueva copia (elegir orígenes) |
| Ctrl+Mayús+N | Nueva copia moviendo |
| Ctrl+V | Pegar rutas como orígenes |
| Espacio | Pausar o reanudar la tarjeta con el foco |
| Supr | Cancelar la tarjeta con el foco (con confirmación si es un movimiento) |
| Ctrl+Mayús+P | Pausar o reanudar todas |
| Ctrl+1 … Ctrl+4 | Nivel 0 a 3 de la tarjeta con el foco |
| Ctrl+H | Historial |
| Ctrl+, | Ajustes |
| Ctrl+F | Buscar (en el historial) |
| Esc | Cerrar el panel abierto |
| Ctrl+Q | Salir |

## 5. Cómo se prueba sin pantalla y sin volcados

### 5.1 Tres capas

1. **copyza-vista (sin Slint)**: casi toda la lógica. El plegado de eventos en `EstadoTareas`, el puente con su límite de refresco (con un reloj inyectado), el formato de cifras en español y en inglés, el redondeo del tiempo restante, el catálogo de textos, los ajustes, los perfiles, las decisiones recordadas y el trazo del gráfico. Los tests usan trazas de eventos grabadas con `copyza cp --json` (gracias a `Deserialize`, §2.6) y tareas de verdad con los dobles de `copyza_core::pruebas`. Compila en segundos y corre igual en los seis runners.
2. **copyza-app con el backend de pruebas de Slint** (`i-slint-backend-testing`, fijado a `=1.19.1` como dependencia de desarrollo). No abre ventanas ni toca OpenGL: renderiza en memoria, el tiempo se simula (`init_integration_test_with_mock_time`, `mock_elapsed_time`) y los elementos se buscan por su rol y su nombre accesibles (`ElementHandle::find_by_accessible_label`, `ElementQuery::match_accessible_role`), con sus acciones (`invoke_accessible_default_action`), teclas (`send_key_combo`), idioma (`set_locale`) y preferencias del sistema (`set_motion_preference`, `set_system_accent_color`). **Comprobado con un prototipo** (2026-12-21, no subido): con `WAYLAND_DISPLAY` y `DISPLAY` sin definir, crea la ventana, encuentra el botón por su nombre accesible e invoca su acción, sin pantalla ni volcados. Requisito: la información de depuración del compilador de Slint; `build.rs` la activa en el perfil `debug` (`CompilerConfiguration::with_debug_info(true)`) y el binario release no la lleva.
3. **Servicios del sistema detrás de un trait** `Escritorio` (notificar, impedir la suspensión, expulsar, suspender, apagar, bandeja, diálogos). Los tests usan `EscritorioFalso`, que apunta las llamadas. La implementación real compila y pasa clippy en los tres sistemas, pero **ningún test la llama**. Las acciones peligrosas (suspender, apagar, expulsar) exigen además un `Permiso` que solo puede construir el `main` del binario, así que ni un test mal escrito puede apagar el runner o la máquina del usuario.

Qué se prueba en la capa 2: que cada tarjeta enseña lo que dice su instantánea (porcentaje, tiempo, nivel); que los botones y los atajos llegan al `Mando` (falso); que el panel de conflictos manda la `Decision` correcta; que se recorre todo el flujo con el teclado; que todo elemento con rol interactivo tiene nombre; que en inglés no queda ninguna cadena en español; y que con «reducir movimiento» no queda ninguna animación activa. El contraste se prueba leyendo los colores del global `Tema` en claro y en oscuro y calculando la razón de WCAG.

Lo que **no** se puede probar en la capa 2: soltar ficheros desde el explorador (pasa por winit, §6.3), la bandeja real, las notificaciones reales y el lector de pantalla. Para soltar ficheros se prueba aparte la función que convierte rutas soltadas en una petición. El resto va al protocolo manual (§8.3).

### 5.2 Ningún volcado

Cada volcado de memoria le sale al usuario como un crash en pantalla, y cada job fallido de la CI le manda un correo. Reglas para toda la fase:

- **Ningún test lanza el binario `copyza-app` con ventana.** Los tests de integración solo lo ejecutan con `--version` o `--ayuda`, que salen antes de iniciar Slint. Crear una ventana real sin pantalla o sin GPU puede acabar en un `SIGSEGV` dentro de Mesa, y eso es un volcado.
- **Nada de `abort()`**: ni `panic = "abort"` en ningún perfil, ni `std::process::abort`, ni pánicos dentro de un `Drop` (un pánico durante otro pánico aborta). Los `ElementHandle` que no aparecen se comprueban con `assert!` y un mensaje, no con índices (el prototipo cayó en un `index out of bounds` antes de activar la información de depuración: un pánico normal, sin volcado, pero es la clase de fallo que hay que evitar en las ayudas de test).
- **Sin pantalla, se sale con un error**: si Slint no puede crear la ventana (`PlatformError`), `main` escribe el motivo y devuelve un código de salida, sin pánico.
- **Prueba de humo opcional**, solo en `prueba-rama.yml` (que siempre acaba en verde y deja el resultado en una línea `RESULTADO`): en Linux con `xvfb-run` y `SLINT_BACKEND=winit-software`, `copyza-app --salir-tras-primer-fotograma` con un límite de 30 s. Si un día revienta, revienta en el runner, no en la máquina del usuario, y no manda correos. No entra en `ci.yml`.
- **En local**, tras cada batería: `coredumpctl list --since <inicio>` vacío (la regla de la Fase 2).

### 5.3 La CI

`ci.yml` no cambia de forma: `cargo test --workspace` en los seis runners ya incluye las capas 1 y 2. Cambia el coste: Slint añade unos 5-9 min a cada compilación limpia (el spike: 559 s en release con `-j 4`); con `rust-cache` se paga una vez por cambio del `Cargo.lock`. El paquete A comprueba con `prueba-rama.yml` si los runners de Ubuntu necesitan paquetes del sistema para compilar Slint (lo esperable es que no: winit, OpenGL y fontconfig se cargan en tiempo de ejecución) y lo anota en `ci.yml` si hace falta.

## 6. Dependencias nuevas

### 6.1 Crates

Licencias y MSRV leídos de los metadatos de crates.io el 2026-12-21 (`cargo metadata` de un proyecto de prueba con todas ellas, sin subir). La columna «árbol» dice qué arrastran que no esté ya.

| Crate | Versión | Licencia | Para qué | Árbol y notas |
|---|---|---|---|---|
| `slint` | `=1.19.1` | GPL-3.0-only OR Slint-Royalty-free-2.0 OR Slint-Software-3.0 (se usa la **GPLv3**) | Interfaz | ~560 crates con todo (el spike: 360 sin bandeja ni pruebas). Características: `std`, `backend-winit`, `renderer-femtovg`, `renderer-software` (respaldo sin GPU), `accessibility`, `system-tray`, `compat-1-2`; `unstable-winit-030` para soltar ficheros (§6.3). **MSRV 1.95** |
| `slint-build` | `=1.19.1` | La misma | Compilar los `.slint` y empaquetar las traducciones (`with_bundled_translations`) | MSRV 1.95 |
| `i-slint-backend-testing` | `=1.19.1` | La misma | Pruebas sin pantalla (solo `dev-dependencies`) | Crate interno de Slint, sin garantía de semver: se fija la versión exacta, igual que `slint` |
| `ksni` | 0.3.x (lo trae Slint) | **Unlicense** | Bandeja en Linux (StatusNotifierItem por D-Bus, en Rust puro) | Llega con la característica `system-tray` de Slint |
| `notify-rust` | **4.18.x** | MIT OR Apache-2.0 | Notificaciones (D-Bus en Linux, `mac-notification-sys` en macOS, `tauri-winrt-notification` en Windows; todas MIT o MIT/Apache) | La 4.19 pasa a zbus 6 y duplicaría zbus (Slint, AccessKit y keepawake usan zbus 5) |
| `rfd` | 0.18.x | MIT | Diálogos de abrir carpeta o ficheros | En Linux usa el portal de XDG por D-Bus (característica por defecto `xdg-portal`), sin GTK |
| `keepawake` | 0.6.x | MIT | Impedir la suspensión durante la copia (logind por D-Bus, `IOPMAssertion`, `SetThreadExecutionState`) | zbus 5 en Linux, `windows` 0.62 en Windows (ya los trae Slint) |
| `sys-locale` | 0.3.x | MIT OR Apache-2.0 | Idioma del sistema | Sin dependencias |
| `zbus` | 5.x | MIT | UDisks2 (expulsar) y logind (suspender y apagar) en Linux, dentro de copyza-io | Ya está en el árbol por Slint y AccessKit; solo en Linux y tras la característica `escritorio` de copyza-io |

**Descartados**: `tray-icon` (MIT/Apache), porque en Linux depende siempre de GTK 3 y Slint ya trae la bandeja con `ksni` en Rust puro; `gettext`/`gettext-rs` (la característica `gettext` de Slint compila GNU gettext, LGPL y C), porque Slint puede empaquetar las traducciones en el binario; `dirs` (las carpetas de configuración se resuelven a mano como `carpeta_diarios_por_defecto`); y crates de IPC para la instancia única (basta un socket TCP en 127.0.0.1 con un testigo aleatorio en un fichero de permisos 0600, con `std`).

**Windows**: expulsar (`CM_Request_Device_EjectW`), suspender (`SetSuspendState`) y apagar (`InitiateShutdownW` con `AdjustTokenPrivileges`) usan `windows-sys`, que ya es dependencia, con características nuevas (`Win32_Devices_DeviceAndDriverInstallation`, `Win32_System_Power`, `Win32_System_Shutdown`). Es FFI con `unsafe`, así que va en copyza-io (regla del `unsafe`), detrás de la característica `escritorio` para que la CLI no lo arrastre. En macOS, `diskutil eject` y `pmset sleepnow` como procesos hijos, sin FFI.

### 6.2 La fuente

**Inter** 4.x, SIL OFL 1.1. No es un crate, así que `cargo-deny` no la ve. La OFL permite empaquetarla con un programa GPL siempre que la fuente conserve su licencia: va como fichero aparte en `crates/copyza-app/fuente/` con `OFL.txt`, con otro nombre de familia («Copyza Sans», porque la modificamos al fijar `tnum`; Inter no tiene nombre reservado), y la licencia se copia en los paquetes de la Fase 7.

### 6.3 Cambios en `deny.toml` y en el MSRV

- `deny.toml` admite hoy `GPL-3.0-or-later` pero no **`GPL-3.0-only`**, que es la única opción libre de Slint: sin cambio, `cargo deny check` falla en sus 14 crates (`slint`, `slint-build`, `slint-macros` e `i-slint-*`). Tampoco admite **`Unlicense`** (`ksni`). Las dos son compatibles con GPL-3.0 (la FSF lista Unlicense como compatible). Propuesta: añadir las dos a `allow`, con un comentario que diga por qué.
- **MSRV**: Slint 1.19 pide Rust **1.95** y el workspace fija 1.94. La 1.18.1 se conforma con 1.92, pero el spike midió la 1.19.1 y la 1.19 es la que trae `DropArea` con `data-transfer` y la bandeja. Propuesta: subir el MSRV a 1.95 (la estable es la 1.100).
- **Soltar ficheros desde el explorador**: el backend winit de Slint 1.19.1 **no entrega** los ficheros soltados desde fuera (`DropArea` solo recibe arrastres internos; el backend no maneja `WindowEvent::DroppedFile`). Se reciben con `slint::winit_030::WinitWindowAccessor::on_winit_window_event` (característica `unstable-winit-030`, otra razón para fijar la versión exacta). winit 0.30 no implementa soltar ficheros en Wayland: ver riesgos (§9).

Las dos primeras son decisiones del usuario (§10).

## 7. Paquetes de trabajo

**A** va primero (2-3 días): declara todas las dependencias de la fase, cambia el MSRV y `deny.toml`, deja `copyza-app` compilando con el tema y el arnés de pruebas, y crea `copyza-vista` vacío con sus tipos. **B** (motor) y **C** (copyza-vista) empiezan a la vez que A, en crates que A no toca; B fija el primer día los tipos nuevos de §2.6 (`Limitante`, `ResumenVistaPrevia`, `DatosAviso`, los campos opcionales) en un commit pequeño a main, para que C programe contra ellos (como la firma de `discos()` en la Fase 2). Luego tres olas de tres paquetes:

| Ola | Agente 1 | Agente 2 | Agente 3 |
|---|---|---|---|
| 1 | A · esqueleto y diseño | B · API del motor | C · copyza-vista y puente |
| 2 | D · ventana de copia | E · conflictos y errores | I · historial e informe |
| 3 | F · nueva copia, soltar, vista previa y atajos | G · bandeja, notificaciones e instancia única | H · al terminar |
| 4 | J · favoritos y perfiles | K · idiomas y accesibilidad | L · medida y cierre |

Cada ola entrega algo usable: tras la 1, `copyza-app` abre una ventana con una copia lanzada por argumentos (`copyza-app ORIGEN... DESTINO`) y su progreso de nivel 1; tras la 2, varias copias con sus niveles, conflictos e historial; tras la 3, el uso diario completo (soltar, bandeja, al terminar); tras la 4, perfiles, inglés, accesibilidad revisada y las medidas.

### 7.1 Propiedad de ficheros

| Fichero | Dueño | Otros |
|---|---|---|
| `Cargo.toml` raíz (`[workspace.dependencies]`, `rust-version`), `deny.toml`, `.github/workflows/*` | A | L añade la medida a `bench.yml` si hace falta |
| copyza-core `estimador.rs`, `limitante.rs` (nuevos), `evento.rs`, `conflicto.rs`, `mando.rs`, `coordinador.rs`, `contexto.rs`, `planificador.rs` (vista previa) | B | I pide a B la línea que anota el historial en `coordinador.rs` |
| copyza-core `historial.rs` (nuevo), `lib.rs` (su `pub use`) | I | B también exporta en `lib.rs`: secciones separadas |
| copyza-cli: `--detalle` con `limita` y el restante nuevo | B | — |
| copyza-cli `historial.rs` (nuevo) y su línea en `main.rs` | I | — |
| copyza-bench `estimacion` (reproducir trazas) | B | — |
| copyza-io `escritorio/` (nuevo: `expulsar.rs`, `energia.rs`), característica `escritorio` | H | — |
| copyza-vista `estado.rs`, `puente.rs`, `formato.rs`, `textos.rs`, `grafico.rs`, `restante.rs`, `ajustes.rs` | C | K amplía `textos.rs` (inglés) al final; J amplía `ajustes.rs` (sección de perfiles) |
| copyza-vista `decisiones.rs` / `perfiles.rs` / `historial.rs` (vista) | E / J / I | — |
| copyza-app `build.rs`, `src/main.rs`, `src/escritorio.rs` (trait y falso), `ui/tema.slint`, `ui/componentes/`, `fuente/`, `tests/comun/` | A | G y H implementan el trait real en sus módulos |
| copyza-app `ui/app.slint`, `ui/copia.slint`, `src/app.rs`, `src/ventana.rs` | D | E, F, I y J añaden su línea en `app.slint` y su `conectar()` en `app.rs`, cada uno en una sección marcada |
| copyza-app `ui/conflictos.slint`, `src/conflictos.rs` | E | — |
| copyza-app `ui/nueva.slint`, `ui/vista_previa.slint`, `ui/atajos.slint`, `src/entrada.rs` | F | — |
| copyza-app `ui/bandeja.slint`, `src/bandeja.rs`, `src/notificar.rs`, `src/vigilia.rs`, `src/instancia.rs` | G | — |
| copyza-app `ui/al_terminar.slint`, `src/al_terminar.rs` | H | — |
| copyza-app `ui/historial.slint`, `src/historial.rs` | I | — |
| copyza-app `ui/ajustes.slint`, `ui/perfiles.slint`, `src/ajustes.rs` | J | — |
| copyza-app `traducciones/`, `src/idioma.rs`, `tests/accesibilidad.rs` | K | todos ponen `@tr()` y nombres accesibles desde el principio |
| `spikes/medir.py` → `crates/copyza-app/medir/`, `docs/benchmarks.md` (sección «Interfaz»), protocolo | L | — |

Grafo de crates al cerrar la fase:

```
copyza-app ──▶ copyza-vista ──▶ copyza-core ──▶ {copyza-io, copyza-hash}
     └────────▶ copyza-io (característica «escritorio»)
copyza-cli ──▶ copyza-core
```

copyza-vista no depende de Slint (§5.1). Si más adelante la CLI quiere el formato localizado o los textos en inglés, puede depender de copyza-vista sin arrastrar la interfaz.

### 7.A Esqueleto de copyza-app y sistema de diseño (casilla 1)

Tareas: todas las dependencias de §6 en `[workspace.dependencies]` y en `Cargo.lock`; MSRV 1.95 y `deny.toml` (si el usuario lo aprueba, §10); `copyza-app` con `build.rs`, características de Slint recortadas, `main` con la salida limpia sin pantalla y `--salir-tras-primer-fotograma`; la fuente «Copyza Sans» (Inter con `tnum`, dos pesos) y su script; el global `Tema` y los componentes base con su accesibilidad; el trait `Escritorio` con `EscritorioFalso`; el arnés de pruebas (`tests/comun/`); crate `copyza-vista` vacío con sus tipos públicos; renderizador elegido midiendo el arranque con FemtoVG, Skia y software (el spike solo midió FemtoVG) y respaldo en software si no hay OpenGL; la ventana de una copia lanzada por argumentos, con el nivel 1 alimentado por el puente de C en cuanto exista.

Criterios: `cargo test --workspace`, clippy, MSRV y `cargo deny check` en verde en los seis runners (validado antes con `prueba-rama.yml`); un test sin pantalla crea la ventana y encuentra la barra y los botones por su nombre accesible; arranque en caliente ≤ 200 ms con la ventana de A en este portátil (mediana de 10) y binario ≤ 20 MiB; las cifras de la fuente tienen todas el mismo avance (test que lee la tabla `hmtx`); `coredumpctl` vacío tras las pruebas.

### 7.B Lo que le falta al motor (casillas 3 y 4; base de 5 y 6)

Tareas: §2.6 completo. `estimador.rs` y `limitante.rs` puros con sus contadores en `Contexto`; `restante_s` desde el estimador y `restante_minimo_s`; `limita` en `Progreso`; `VistaPrevia` con `comparar_en_vista_previa`; `Decision::ReemplazarSiMasNuevo`; `disco` en el estado `en_cola`; `datos` en los avisos; `Deserialize` en los eventos; `copyza cp --detalle` enseña «Limita: disco de destino (USB)»; `copyza-bench estimacion trazas/*.jsonl`, que reproduce trazas y da el error del estimador; opcionalmente `Mando::limitar` y `Mando::discreto`.

Criterios:
- Estimador con trazas sintéticas: a velocidad constante, el restante baja un segundo por segundo (± 1 s) y nunca sube; tras un escalón real a la mitad de velocidad, converge en ≤ 15 s sin saltos de más del doble entre dos segundos seguidos; con una caída de caché SLC (traza del paquete G de la Fase 2), converge en ≤ 15 s; en pausa no cuenta.
- Con trazas reales de `grandes`, `pequenos` y `mezcla` (este portátil y la CI): del 10 % al 90 % del progreso, el error absoluto medio frente al tiempo que de verdad quedaba es ≤ 20 % y el 90 % de las muestras queda dentro del ± 30 %.
- `limita` dice `por_fichero` en `pequenos`, `disco_destino` hacia un loop con `--limite` alto, `limite` con `--limite 10M` y `escaneo` al principio de una copia de 100 000 ficheros, en tests con dobles y con `BackendConLatencia`.
- Los contadores por etapa no cuestan más de un 1 % en `pequenos` (mediana de 5 intercaladas).
- `--simular --json` termina con un `vista_previa` cuyos totales cuadran con la copia real hecha después (mismos ficheros, mismos bytes, mismos saltados idénticos con `comparar_en_vista_previa`).
- La batería de integridad sigue en verde y el JSON de la versión 1 de los eventos no cambia salvo por campos nuevos opcionales (test de compatibilidad con eventos de la Fase 2 grabados).

**Estado (paquete B, 2026-12-21).** Hecho §2.6 salvo el opcional 9 (`Mando::limitar` y `Mando::discreto`, que tocan el freno compartido y se dejan para la Fase 6) y el historial (8, paquete I).

- **Estimador** (`estimador.rs`): el modelo, el estabilizado y la honestidad de §3.1, con dos añadidos: si los tres últimos incrementos se salen del modelo por el mismo lado (×1,3), se olvida casi todo lo anterior (sin eso, con 20 s de vida media, un escalón tardaba más de 30 s en verse); y la corrección no multiplica ni divide el valor por más de 1,5 en un segundo y, una vez empezada, sigue hasta quedar a un 3 %. Mientras se escanea no hay cuenta atrás (la cota inferior crece con lo que aparece). Cumple los criterios sintéticos (tests de `estimador.rs`: velocidad constante, escalón a la mitad, caída de la caché SLC con las cifras del paquete G de la Fase 2, pausa, ficheros pequeños con un clonado gigante en medio, dispersión alta).
- **Con trazas reales no cumple.** Nueve trazas de este portátil (`copyza cp --json --estrategia flujo`, mismo disco; seis con carga de 14 a 25 por otros agentes y tres con carga de 3 a 7), del 10 al 90 %: error medio del 35 al 51 % en `grandes`, del 24 al 365 % en `mezcla` y del 23 al 60 % en `pequenos`; dentro del ±30 % entre el 0 y el 82 % de las muestras (`copyza-bench estimacion`, que también da el modelo sin estabilizar: 31-37 % en `grandes`). Tres causas, ninguna del estabilizado: (1) `bytes_hechos` cuenta lo **leído**, y con la caché de páginas la lectura va por delante de la escritura real: la copia empieza rápida, se frena cuando la caché sucia se llena y acaba con la sincronización y la verificación (en `grandes`, `bytes_verificados` es 0 hasta 3 s antes del final); (2) en `mezcla` el último 40 % de los bytes pasó en 2-3 s, a más de 400 MB/s, tras un tramo lento: el modelo aprende el coste por byte del tramo lento (bytes y ficheros avanzan casi proporcionales y el ajuste no separa el coste por byte del coste por fichero) y sobrestima hasta 5 veces; (3) la velocidad no es estacionaria con esta carga (la misma `mezcla` tardó 82, 34 y 39 s). Ninguna variante probada (vida media de 20 a 1000 s, umbral del cambio de régimen, corrección más rápida) baja de un 30 % en `grandes`. Siguientes pasos, abiertos: un contador de bytes ya duraderos en el motor para el término de lo escrito y no sincronizado, una cota del coste por byte con la velocidad de los ficheros grandes vistos, y medir con el disco en reposo y en la CI.
- **Tiempo restante con trazas reales (fase3-b2, 2026-12-22): no cumple el criterio; decisión.**
  - *Qué se cambió.* (1) El motor cuenta lo de verdad hecho, con contadores monótonos (un atómico más por trozo): `bytes_copiados`, `ficheros_por_confirmar`, `bytes_por_verificar` y `bytes_por_volcar`, opcionales en `MetricasMotor`; el modelo pasa a ser el de trabajo de §3.1. (2) Se confirmó la causa antes de tocar nada con las nueve trazas viejas: con el término de verificación, el modelo «a toro pasado» (el coeficiente final aplicado desde el principio) baja al 1-9 % en `grandes` y `pequenos`; la caché sucia pesaba poco aquí (`dirty_bytes` de 256 MB). (3) Fallo del estabilizado, también en main: el tope de subida (×1,5 por segundo) se aplicaba tras la cuenta atrás, así que con un valor publicado de 2 s lo que dejaba subir era menos de lo que quitaba la cuenta atrás y se quedaba en 0-2 s mientras el modelo decía 15-25 (`video-3`, `mezcla-3`). Ahora el tope cuenta desde el valor de antes de la cuenta atrás. (4) El «calculando…» de §3.1 ante un modelo más del doble de lo publicado. Al revés solo por debajo de la cuarta parte (el test del clonado de 50 GB a mitad): con la mitad, una racha rápida contra la caché de páginas hace optimista al modelo y en `mezcla-2` invalidar daba un 53 % de error en lugar de un 10 %.
  - *Medida.* 15 trazas nuevas con el disco en reposo (bajo el cerrojo, sin compilaciones y carga < 4 durante 8 s antes de cada una; `--estrategia flujo`, caché del origen vaciada): `codigo`, `grandes`, `mezcla`, `pequenos` y `video`, tres repeticiones; ρ y κ se eligieron con las dos primeras (rejilla ρ 0-0,5, κ 0,01-0,1) y la tercera se dejó aparte. `copyza-bench estimacion` da ahora también la columna «ventana», con lo que se lee: por debajo de 10 s la interfaz dice «unos segundos», así que si real y estimado son los dos menores de 10 s cuenta como acierto. Error medio / muestras dentro del ±30 % (del 10 al 90 %), en segundos exactos y como se leen:

    | traza | dura | segundos | se lee | antes (se lee) |
    |---|---|---|---|---|
    | codigo-1/2/3 | 8 s | 42-53 % / 0-7 % | 0 % / 85-90 % | igual |
    | grandes-1/2/3 | 6-7 s | 9-33 % / 51-80 % | 0 % / 80-87 % | igual |
    | pequenos-1/2/3 | 19-20 s | 25-38 % / 40-71 % | 6-12 % / 87-98 % | igual |
    | mezcla-1 | 65 s | 17 % / 86 % | 17 % / 86 % | 20 % / 82 % |
    | mezcla-2 | 17 s | 10 % / 100 % | 7 % / 100 % | igual |
    | mezcla-3 (aparte) | 36 s | 40 % / 31 % | 40 % / 31 % | 77 % / 12 % |
    | video-1 | 22 s | 32 % / 30 % | 31 % / 30 % | igual |
    | video-2 | 8 s | 23 % / 69 % | 0 % / 88 % | igual |
    | video-3 (aparte) | 26 s | 60 % / 17 % | 60 % / 17 % | 74 % / 15 % |

    («antes» es el estimador con los contadores nuevos pero sin los cambios (3) y (4).) Lo que falta para el 90 % en `codigo`, `grandes` y `video-2` es el primer segundo, en que se enseña «calculando…» (con 1 s de datos no hay ajuste); contando solo lo mostrado, esas copias, `pequenos-1` y `mezcla-2` cumplen.
  - *Por qué no llega.* En segundos exactos, una copia de menos de 10 s no puede cumplir: un segundo de error ya es más del 10 %, y por eso la interfaz redondea a «unos segundos». Lo que no cumple de verdad son las copias cuya velocidad cambia a mitad sin aviso: en `video` el SSD de destino agota su caché SLC tras ~3,7 GB y pasa de ~900 a ~120 MB/s (con la caché sucia llena en 256 MB todo el rato), y en `mezcla` el tramo de ficheros pequeños y el de grandes van a velocidades muy distintas que dependen del orden. Ni el modelo sin estabilizar (la columna «modelo») lo ve antes de que pase: en `video-1`, con el 70 % copiado dice 4 s y quedan 17; ningún parámetro lo arregla sin estropear el resto (rejilla de vida media, umbral de régimen, espera y velocidad de la corrección en el prototipo en Python de las trazas: la media de las 15 se queda en un 31-34 % en segundos).
  - *Decisión.* No se baja el criterio ni se marca la casilla del PLAN. Se descartó enseñar un rango: con el modelo equivocado antes del cambio, un rango que cubriera `video-1` (4 s dichos, 17 reales) tendría que ir de 1 a 4 veces y no diría nada. Se descartó también esconder el valor mientras el modelo no es estable (ventana de 3 s con razón ≤ 1,25 o 1,5, en el prototipo): en las trazas que fallan se escondía el 40-90 % del tiempo y lo poco mostrado seguía con un 47-59 % de error. Se aplica lo que sí ayuda sin esconder de más: el «calculando…» cuando el modelo pasa a más del doble de lo publicado, porque enseñar un número que el propio estimador ya sabe que es menos de la mitad de lo que queda no es honesto; en las trazas de la tercera repetición, que no se usaron para ajustar ρ y κ, baja el error de `mezcla-3` del 77 al 40 % y el de `video-3` del 74 al 60 %; en las otras, `mezcla-1` pasa del 20 al 17 % y el resto no cambia. Lo que se publica sigue siendo una estimación con la velocidad de ahora: en copias con un cambio de velocidad a mitad, la interfaz la corrige en cuanto el modelo lo ve. Queda abierto usar el historial (paquete I) para saber que un destino concreto se frena tras unos GB.
- **Qué limita** (`limitante.rs`): contadores de tiempo por etapa en `Contexto` (lote entero, esperando lote, leyendo, escribiendo, hash, freno por límite y por modo discreto, bloqueado entregando a la cola siguiente, verificadores ocupados), acumulados en el hilo y sumados una vez por lote. Para separar leer de escribir, copyza-io avisa del tiempo de cada escritura del flujo propio (`Observador::escrito`, método nuevo con implementación vacía por defecto). Función pura `decidir` sobre una ventana de 2 s (y al menos 0,5 s antes del primer valor) e histéresis de 3 s (salvo en los 2 s que siguen al primer valor, provisionales: con medio segundo de datos la primera decisión puede salir mal y, fijada 3 s, una copia corta no cambiaba nunca; pasaba en macOS x86_64 de la CI). Probado con dobles (`tests/fase3.rs`): `disco_destino` y `disco_origen` con un backend que tarda 40 ms por escritura o por lectura de trozo, `por_fichero` con `BackendConLatencia` y ficheros de 1 KB, `limite` con `--limite`, `escaneo` con un listado que tarda 40 ms por carpeta y `en_cola` en el test de las colas. Copias reales aquí: `pequenos` da `por_fichero` (y, al final de una pasada con carga, `verificacion`), `grandes` da `disco_destino` y `mezcla` alterna `por_fichero` y `disco_destino` según el tramo. No probado: un loop de verdad como destino (hace falta root).
- **Coste**: `pequenos` de tmpfs a tmpfs (sin disco, el peor caso para el coste de CPU), flujo propio, 21 pares intercalados frente a main: mediana de las diferencias por par +0,39 % (medianas: 1031 ms main, 1023 ms esta rama; carga 11-15). En el disco, el ruido (de 6,8 a 20 s la misma copia, 5 pares) tapa cualquier diferencia. La primera versión, que sumaba en los atómicos compartidos en cada trozo, costaba un 1,65 %; ahora se acumula en el hilo y se vuelca cada 100 ms o al acabar el lote (así un lote de un fichero grande también se ve mientras dura).
- **Vista previa**: el planificador lleva el resumen al simular; los idénticos probables (mismo tamaño y fecha) no leen nada y con `comparar_en_vista_previa` (`copyza cp --simular --comparar`) se comparan leyendo. El test cuadra ficheros, bytes, idénticos, saltados y carpetas con la copia real hecha después.
- **Eventos**: `Deserialize` en `Evento` y `CuerpoEvento`; un test lee 58 eventos grabados con el binario de la Fase 2 y los vuelve a escribir byte a byte igual. `datos` en `caida_velocidad`, `espacio_justo` y `sincronizacion_lenta`; `disco` en el `estado` `en_cola`, que además emite `progreso` con `limita: en_cola` mientras espera.
- **CLI**: `--detalle` escribe «limita: disco de destino (USB)» cada vez que cambia; el progreso dice «quedan al menos 3 min» mientras se escanea; la cola dice qué disco espera; `--simular` dice si cabe.

### 7.C copyza-vista: estado, puente y formato (base de casillas 2 y 4)

Tareas: `EstadoTareas` (plegado de todos los eventos, con tope de 1 000 errores y conflictos en memoria por tarea); `Instantanea` con lo que necesitan los cuatro niveles; `Puente` (§2.3) con reloj inyectable, tic de 100 ms o 1 s, urgentes y una sola entrega en vuelo; formato de bytes, velocidades, cifras y duraciones en español y en inglés; redondeo del restante (§3.1); catálogo de textos (estrategia, `limita`, avisos con `datos`, `TipoError`, `CodigoSugerencia`) en español; historia del gráfico (60 s) y su trazo; `ajustes.rs` (JSON en la carpeta de configuración de cada sistema, escrito con temporal y renombrado; idioma, tema, nivel por defecto, política de conflictos, «al terminar», reducir movimiento).

Criterios: el puente nunca deja de vaciar un canal aunque la entrega no se aplique (test con una interfaz falsa que tarda 1 s: el motor no se frena y la memoria no crece); con 10 tareas a 100 ms, como mucho 10 entregas por segundo; ninguna entrega en reposo; un conflicto o el fin llegan en ≤ 20 ms con el reloj simulado; las trazas grabadas dan las mismas instantáneas que el motor en vivo; `ajustes.json` corrupto o de una versión futura no impide arrancar (se usa el de por defecto y se guarda una copia del malo).

### 7.D Ventana de copia con los niveles 0 a 3 (casillas 2 y 3, y el restante visible de la 4)

Tareas: `app.slint` (ventana principal: cabecera, lista de tarjetas, zona vacía), `copia.slint` (tarjeta con los cuatro niveles), conexión con el puente y el `Mando`, pausar y cancelar (también «todas»), estado `en_cola` con el disco que espera, «qué limita» y la estrategia en una frase (nivel 2), gráfico, nivel 3 con exportación de eventos, `pendientes()` al arrancar con «Reanudar».

Criterios: tests sin pantalla para cada nivel con instantáneas fijas (lo que se ve y su nombre accesible); copia real de un corpus pequeño desde un test que usa la ventana con el backend de pruebas, la pausa, la reanuda y la termina; dos tareas al mismo «HDD» simulado: la segunda sale «En cola: esperando al disco …» y empieza sola; tareas pendientes de un diario de prueba salen con «Reanudar» y terminan bien.

### 7.E Panel de conflictos y errores (casilla 5)

Tareas: §4.3. `conflictos.slint`, `decisiones.rs` (qué decisión y con qué alcance, y «recordar siempre» en los ajustes o en el perfil activo); «Reintentar los fallidos»; aviso al final con `esperando_decisiones` (tarjeta y bandeja).

Criterios: con 1 000 conflictos simulados, la copia del resto no espera a nadie y la lista se desplaza con fluidez (lista virtual: el tiempo de actualización no depende del número de filas); cada decisión manda al `Mando` lo que dice el botón (test con mando falso y otro con una tarea real); «recordar siempre» cambia la política de la siguiente copia; en ningún momento aparece una ventana modal (test que cuenta ventanas).

### 7.F Nueva copia: soltar, diálogos, vista previa y atajos (casillas 6 y parte de 7)

Tareas: panel «Nueva copia» (orígenes, destino, copiar o mover, perfil y «Vista previa»), soltar ficheros con el gancho de winit (§6.3), pegar rutas (Ctrl+V: texto con rutas o `text/uri-list` cuando el portapapeles lo dé), `rfd` para elegir, panel de vista previa con el `ResumenVistaPrevia` y sus listas, `atajos.slint` con la tabla de §4.4.

Criterios: soltar ficheros funciona en Windows, macOS y Linux con X11, comprobado a mano (protocolo); en Wayland, si winit no lo permite, la zona de soltar lo dice y ofrece «Abrir…» y pegar, y queda anotado en el riesgo; la función que convierte rutas soltadas o pegadas en una `Peticion` tiene tests con rutas raras (espacios, no UTF-8, `file://` con `%20`); la vista previa de un corpus con conflictos cuadra con la copia real (mismo test que B, desde la interfaz); cada atajo de la tabla tiene su test con `send_key_combo`.

### 7.G Bandeja, notificaciones, vigilia e instancia única (casillas 7 y 8, parte)

Tareas: `SystemTrayIcon` de Slint con menú (mostrar, pausar o reanudar todas, salir) y descripción con el progreso total; icono según el estado (copiando, esperando decisiones, error); cerrar la ventana la oculta si hay copias (§2.5) y detección de que no hay bandeja (sin `org.kde.StatusNotifierWatcher` en Linux); notificaciones al terminar cada tarea y cuando una espera decisiones (`notify-rust`); impedir la suspensión mientras alguna tarea copia o verifica (no en pausa) con `keepawake`; instancia única (§2.1).

Criterios: con `EscritorioFalso`, la bandeja recibe el porcentaje y el estado correctos y la vigilia se toma y se suelta en los momentos correctos (test con secuencias de estados); lanzar dos veces deja un proceso y dos tareas (test de `instancia.rs` con dos «procesos» en hilos y un puerto de prueba); a mano, en los tres sistemas: icono, menú, notificación y suspensión impedida (`systemd-inhibit --list`, `pmset -g assertions`, `powercfg /requests`).

**Estado (paquete G, 2026-12-21).**

- **Bandeja** (`src/bandeja.rs`, `ui/bandeja.slint`): `Observador` mira cada instantánea y solo llama al `Escritorio` si algo cambia. Icono dibujado en Rust, con un color y un signo por estado; manda decidir, luego error, luego copiando. El icono está mientras viva el proceso. En Linux se comprueba `IsStatusNotifierHostRegistered` en `org.kde.StatusNotifierWatcher` desde otro hilo; en Windows y macOS siempre la hay.
- **Cerrar la ventana**: sin copias, sale; con copias (también en pausa), se oculta y se dice con una notificación la primera vez de cada sesión; sin bandeja, se minimiza. Cuando acaban las copias con la ventana oculta, el proceso sigue en la bandeja hasta «Salir»: así queda a la vista el resultado y el paquete H puede hacer su cuenta atrás. «Salir» con copias lo pregunta en la propia ventana (`VentanaPrincipal.salir()`, que también sirve para Ctrl+Q).
- **Vigilia** (`src/vigilia.rs`): solo con alguna tarea `en_curso`. La toma y la suelta un hilo propio, porque en Windows el estado es del hilo que lo pide. En Linux y macOS se impide también la suspensión pedida, si el sistema deja; en Windows, solo la de inactividad.
- **Notificaciones** (`src/notificar.rs`): fin de cada tarea (no si la canceló el usuario, ni en una vista previa, ni con «al terminar: nada») y tarea que espera decisiones. En macOS salen a nombre del Finder y en Windows al de PowerShell hasta los instaladores de la Fase 7 (§9).
- **Instancia única** (`src/instancia.rs`): un cerrojo de fichero dice quién es la primera (lo suelta el sistema si el proceso muere) y un fichero 0600 trae el puerto de 127.0.0.1 y el testigo. Se mira **antes** de crear la ventana, y no tras el primer fotograma como decía §2.5, para que la del segundo proceso no parpadee. Con `--salir-tras-primer-fotograma` no se mira.
- **Pruebas**: `tests/bandeja.rs`, `tests/instancia.rs` y `tests/bandeja_en_vivo.rs`, sin pantalla. El escritorio de verdad lo prueba `humo/escritorio.sh`, solo desde `prueba-rama.yml`: el binario con su ventana en los tres sistemas y, en Linux, con una bandeja y un servidor de notificaciones falsos en un D-Bus aparte.

### 7.H Al terminar: expulsar, suspender o apagar (casilla 8, resto)

Tareas: en copyza-io, característica `escritorio`: `expulsar(ruta)` (UDisks2 con zbus en Linux, `diskutil eject` en macOS, `CM_Request_Device_EjectW` en Windows) y `suspender()`/`apagar()` (logind en Linux, `pmset` y `osascript` en macOS, `SetSuspendState` e `InitiateShutdownW` en Windows), todo con el `Permiso` de §5.1; en copyza-app, la opción «Al terminar» por tarea (nada, notificar, expulsar el destino) y global («cuando terminen todas»: suspender o apagar), con una cuenta atrás de 60 s cancelable en la ventana y en una notificación.

Criterios: expulsar solo se ofrece si el destino es `extraible`, y solo actúa tras el `fin` de **todas** las tareas que usan ese disco (diario cerrado y sincronizado); si el sistema se niega («ocupado»), la notificación dice el motivo y no se reintenta solo; suspender o apagar no ocurren si alguna tarea está en `esperando_decisiones`, en pausa o en cola; los tests usan `EscritorioFalso` y comprueban el orden (fin → cuenta atrás → acción); a mano en los tres sistemas con una memoria USB.

**Estado (paquete H, 2026-12-21).**

- **Dónde**: `copyza_io::escritorio` (`expulsar.rs`, `energia.rs`; característica `escritorio`, que solo activa copyza-app), `copyza-app/src/al_terminar.rs` y `ui/al_terminar.slint`. La lógica es `Gestor`, puro: recibe instantáneas del puente y segundos, y devuelve órdenes. `ConAccionesReales { base, permiso }` añade las tres acciones de verdad al escritorio del paquete G; el `Permiso` sigue saliendo solo de `ejecutar`.
- **Linux**: UDisks2 desmonta todas las particiones del disco, cierra las cifradas y le corta la corriente (`PowerOff`); en tarjetas, discos ópticos y lectores con varias ranuras usa `Eject`, para que no desaparezca el lector. Nunca con `force`, y se niega si el sistema vive en ese disco. Suspender y apagar, con logind (`CanSuspend`/`CanPowerOff` antes; respeta los bloqueos de `systemd-inhibit`).
- **macOS**: `diskutil eject diskN`, `pmset sleepnow` y System Events con `osascript` (la primera vez, macOS pide permiso para controlarlo).
- **Windows**: `CM_Request_Device_EjectW` sobre el dispositivo que Windows marca como extraíble (el USB, no el disco), `SetSuspendState` e `InitiateShutdownW` sin `SHUTDOWN_FORCE_OTHERS`. Se descartó `IOCTL_STORAGE_EJECT_MEDIA`: va por volumen y no por disco.
- **Decisiones**: una copia con errores o cancelada no expulsa su disco (hace falta para reintentar o reanudar). Suspender o apagar no ocurren si alguna copia terminó con errores; los ficheros saltados a propósito no son errores, y una cancelada no lo impide si otra terminó bien. Una copia nueva detiene la cuenta atrás, que empieza de cero cuando esa termina. Si a los 60 s aún se está expulsando un disco, espera. La elección vale una vez y no se guarda.
- **Pruebas**: `copyza-app/tests/al_terminar.rs`, con `EscritorioFalso` y tiempo simulado; en copyza-io, el plan de expulsión con objetos de UDisks2 inventados. Ninguna prueba llama al sistema.
- **Con G**: la `base` de `ConAccionesReales` es `bandeja::EscritorioReal`, así que las notificaciones de H salen de verdad. G no notifica el fin de una copia para la que se eligió «Nada» en el panel (`al_terminar::accion`).
- **Pendiente**: cancelar desde la propia notificación (`Escritorio::notificar` no tiene acciones), y la prueba a mano en los tres sistemas con una memoria USB.

### 7.I Historial e informe exportable (casilla 9)

Tareas: §3.4. `historial.rs` en copyza-core (con la línea de `coordinador.rs` que pone B), `copyza historial`, vista de historial en la GUI con búsqueda, detalle de cada entrada y «Exportar informe» (JSON y texto; manifiesto si hay huellas); retención.

Criterios: dos procesos que terminan copias a la vez no pierden entradas (test con dos `Motor` en procesos hijos y la base ocupada adrede: la entrada pendiente se funde después); buscar en 5 000 entradas tarda ≤ 20 ms; el JSON exportado se vuelve a leer con `serde` y da el mismo `Informe`; las copias de la CLI salen en la GUI y al revés.

**Estado (paquete I, 2026-12-21).**

- **Dónde**: `historial/historial.redb` dentro de la carpeta de los diarios (por defecto `~/.local/state/copyza/diarios/historial/`, `~/Library/Application Support/Copyza/diarios/historial/`, `%LOCALAPPDATA%\Copyza\diarios\historial\`). Va en una subcarpeta y no al lado de `diarios/` para que cada `--diarios` (y cada test) tenga el suyo; `pendientes()` no lo ve porque solo mira los `.redb` de la carpeta. En la misma subcarpeta, los `historial-pendiente-<clave>.json` y `manifiestos/<clave>.blake3`.
- **Formato**: tablas `meta` (`version` = 1 y `retencion`) y `entradas`, con clave `<inicio en ms, 13 cifras>-<tarea>` (ordena por inicio y no duplica al fundir dos veces) y valor JSON de `EntradaHistorial`: `clave`, `version_copyza`, `fin_ms`, `peticion` (operación, orígenes, destino, si es «dentro de» y `Opciones`), `informe` (el `Informe` del motor con como mucho 1 000 errores), `errores_total`, `entorno` (sistema, arquitectura y `DiscosRuta` de orígenes y destino) y `manifiesto` (opcional). Se anota toda tarea que termina (completada, con errores, cancelada o fallida), no las simulaciones ni las verificaciones, ni tras un corte. Una tarea reanudada da otra entrada (otro inicio).
- **Anotación**: el coordinador llama a `historial::anotar_tarea` justo antes del evento `fin` (sección `// --- I: historial ---` de `coordinador.rs`), así que cuando la CLI o la GUI ven el `fin`, la entrada ya está. Abrir, escribir con durabilidad inmediata y cerrar; si la base sigue ocupada a los 2 s, la entrada queda en el fichero pendiente (escrito con temporal y renombrado) y la funde la siguiente operación de cualquier proceso. Un fallo del historial nunca hace fallar la copia.
- **Retención**: 5 000 entradas por defecto; al anotar se borran las más antiguas que sobren (y sus manifiestos). Se cambia con `copyza historial --retener N` (o `Historial::fijar_retencion`) y se guarda en la propia base, así que vale para la CLI y la GUI.
- **Manifiesto**: si la tarea pidió eventos por fichero (perfil «generar manifiesto»), se escribe con las huellas que quedaron en el diario, con rutas relativas a la carpeta de destino. Solo BLAKE3 y SHA-256.
- **Informe exportado** (`InformeExportado`, versión 1): `formato: "copyza-informe"`, la entrada entera y el `Informe`; al lado, el texto legible en el idioma de la interfaz (`copyza-vista`) y la copia del manifiesto. El JSON y la CLI llevan las fechas en UTC; la interfaz y el texto, en hora local (`copyza_vista::fecha`), y el texto dice el desfase.
- **CLI**: `copyza historial [TEXTO]... [--desde F] [--hasta F] [--resultado R] [-n N] [--json] [--informe ID] [--exportar ID CARPETA] [--borrar ID] [--retener N] [--retener-dias N|siempre] [--detalle ID] [--diarios D]`.
- **Cifras** (portátil, perfil de tests sin optimizar): buscar en 5 000 entradas en memoria, mediana 0,8 ms y peor 1,7 ms (la meta es 20 ms); cargar las 5 000 del disco, unos 260 ms, en el hilo de servicios.
- **Pruebas**: `copyza-core/tests/historial.rs` (dos procesos hijos con la base ocupada adrede y sin ocupar, ida y vuelta del JSON, manifiesto verificado contra el destino, retención), `copyza-cli/tests/historial.rs` (copia de la CLI y copia con el motor en el proceso, como la GUI, vistas desde los dos lados), `copyza-vista/tests/historial.rs` y `copyza-app/tests/historial.rs` (panel sin pantalla: buscar, abrir, exportar con el escritorio falso, borrar).
- **Registro completo (paquete R2 del rediseño, 2026-12-24; `fase3-rediseno.md` §2.6).** Cada entrada nueva (`version_entrada` = 2) lleva un `RegistroCopia` (`copyza-core/src/registro.rs`): decisiones de conflictos agregadas por tipo y por quién (automático o el usuario, contando como del usuario lo que resolvió un «para todos»), con la primera y la última hora; línea de tiempo (inicio, cambios de estado, conflictos, errores, avisos, sin espacio y fin; como mucho 500 puntos, los iguales seguidos se juntan con `veces`); la velocidad suavizada de toda la copia en ≤ 600 muestras `[t_ms, bytes_s]` de `paso_ms` (empieza en 250 ms y se dobla al llenarse; 0 mientras no está en curso); los tramos del limitante en rachas (≤ 1 000) y el reparto en %; y el pico de velocidad con su momento. Lo recoge un `Recolector` dentro del emisor de eventos de la tarea (sección R2 de `contexto.rs`), con O(1) por evento y memoria acotada, así que vale igual para la CLI y la GUI. Va en una tabla aparte, `registros`, para que la lista siga siendo ligera: `cargar` y `buscar` lo traen a `None`, `entrada` y `registro(clave)` lo leen, `exportar` lo incluye (`InformeExportado` versión 2) y borrar o podar lo quita. Las entradas de la versión 1 se leen con `version_entrada` = 1 y sin registro (test con una entrada guardada por el código anterior, `tests/datos/historial-entrada-v1.json`). La base sigue en `version` = 1: un Copyza anterior ignora la tabla nueva.
- **Retención por días** (además de la de número): `Historial::fijar_retencion_dias(Option<u32>)` y `retencion_dias()`, con `None` = siempre; por defecto 90 días; los Ajustes ofrecen `RETENCIONES_DIAS` (30, 90, 365, siempre). Cuenta desde el fin de la copia (`fin_ms`) y se guarda en `meta` (`retencion_dias`, 0 = siempre). En la CLI, `--retener-dias N|siempre`; `--detalle ID` enseña el registro en texto.

### 7.J Destinos favoritos y perfiles (casilla 10)

Tareas: favoritos (destino con nombre, en la zona vacía y en la nueva copia) y destinos recientes (los 10 últimos del historial); perfiles («Backup de fotos → disco USB, verificar completa, saltar idénticos, discreto, al terminar expulsar») con las opciones que la interfaz expone de `Opciones`; perfil por defecto; editor en `ajustes.slint`/`perfiles.slint`.

Criterios: un perfil aplicado produce exactamente las `Opciones` que dice (test de ida y vuelta); un favorito cuyo disco no está conectado sale atenuado y explica por qué; los perfiles de una versión anterior de `ajustes.json` se leen (test con un fichero fijo).

**Estado (paquete J, 2026-12-22).**

- **Dónde**: copyza-vista `perfiles.rs` (`Perfil`, `opciones` y `de_opciones`, validación y límite en MB/s), `destinos.rs` (`Favorito` con su `DiscoGuardado`, `Sondeo`, `disponibilidad`, `recientes`) y la sección J de `ajustes.rs`; copyza-app `src/ajustes.rs`, `ui/ajustes.slint`, `ui/perfiles.slint` y `ui/destinos.slint`, más líneas marcadas «J» en `app.slint`, `nueva.slint`, `app.rs`, `entrada.rs` y `lib.rs`.
- **Perfiles**: guardan lo que la interfaz enseña de `Opciones`: verificación, saltar idénticos, qué hacer si difieren (o la política general), discreto, límite de velocidad y «generar manifiesto» (`eventos_por_fichero` y `calcular_huellas`), más un destino propuesto y «al terminar» (o lo de los ajustes). Lo demás sale de las opciones de base. La nueva copia se abre con el perfil por defecto (y su destino, si aún no hay uno) y deja elegir otro o «Sin perfil»; la vista previa usa el mismo perfil. Las copias por argumentos o de otra instancia usan el perfil por defecto; «Reintentar los fallidos» sigue con las opciones de base (es del paquete E). El «al terminar» del perfil se le pasa al panel del paquete H en cuanto la tarea sale en una instantánea.
- **Editor** (panel de ajustes, Ctrl+, o «Ajustes»; Esc lo cierra): perfiles nuevos, editar, borrar y marcar el de por defecto, con aviso en línea si falta el nombre, se repite o el límite no es un número. En el mismo panel: tema y «reducir movimiento» (al momento), la política de conflictos (al momento, por `Recordadas`), y el nivel y «al terminar» por defecto, que valen desde el próximo arranque porque la configuración de D y H se fija al arrancar. El idioma queda para K.
- **Favoritos**: se guardan desde la nueva copia («Guardar como favorito») con el disco en el que están (identificador, modelo y nombre); en el panel se renombran y se quitan. Salen en la zona vacía y como fichas en la nueva copia, junto a los **recientes** (los 10 últimos destinos distintos del historial que no son favoritos). La disponibilidad se mira en el hilo de servicios (500 ms tras arrancar, al abrir la nueva copia o los ajustes, al cambiar la lista y cada 5 s mientras se ven): si falta la carpeta, se mira el disco de la carpeta existente más cercana; si es el guardado (por modelo, porque el identificador cambia al reconectar), «se creará al copiar»; si no, atenuado y sin usar, con «El disco «Kingston DataTraveler (USB)» no está conectado» (también como descripción accesible). Sin disco guardado, atenuado con «no se encuentra la carpeta»: crear la carpeta en el disco del sistema donde estaba montado un USB sería peor. Dos memorias del mismo modelo cuentan como el mismo disco.
- **`ajustes.json`**: la versión sigue en 1 (solo hay campos nuevos). Perfiles y favoritos se leen con tolerancia: uno que no se entiende se descarta sin perder los demás; los nombres vacíos o repetidos se quitan y un perfil por defecto que no existe se olvida. Se guarda releyendo el fichero, para no pisar lo que haya escrito otro proceso o «recordar siempre».
- **Pruebas**: `copyza-vista/tests/perfiles.rs` (cada campo de `Opciones` escrito a mano frente a un perfil; cada opción del perfil cambia solo su campo; ida y vuelta perfil → `Opciones` → perfil con 56 combinaciones y por JSON; los fijos `tests/datos/ajustes-v1-sin-perfiles.json`, como escribía la aplicación antes de J, y `ajustes-v1-perfiles.json`, el primer formato con perfiles, congelado y con entradas malas; recientes desde un historial real), pruebas unitarias de `destinos.rs` y `copyza-app/tests/ajustes.rs` sin pantalla (Ctrl+, y Esc; ajustes generales aplicados y guardados; un perfil creado con el editor llega entero a una copia real, comprobado en su entrada del historial; validación y borrado; favorito con el disco desconectado atenuado y con su explicación, y usable al conectarlo; guardar, renombrar y quitar favoritos; todo lo interactivo del panel con nombre; «al terminar» del perfil hacia el panel de H).
- **Para probar a mano**: con una memoria USB real en los tres sistemas, que el favorito se atenúa al quitarla y vuelve en ≤ 5 s al conectarla (en Windows y macOS no se ha visto qué modelo da `discos()`); que «Expulsar el disco» de un perfil expulsa de verdad al terminar.

### 7.K Idiomas y accesibilidad (casilla 11)

Tareas: textos de Slint con `@tr()` desde el principio (regla para todos); traducción al inglés en `traducciones/en/` empaquetada con `with_bundled_translations`; catálogo de Rust en inglés (copyza-vista); idioma automático con `sys-locale` (`es-*` → español; el resto, inglés) o elegido en los ajustes; revisión de accesibilidad: roles y nombres, orden del foco, foco visible, región viva (`accessible-live-region`) solo para fin, errores nuevos (agrupados) y conflictos pendientes, nunca para el progreso; contraste; reducir movimiento; protocolo con lector de pantalla.

Criterios: el test de cobertura de `.po` y del catálogo da cero cadenas sin traducir; con el idioma en inglés, un recorrido de la ventana no encuentra ninguna palabra del español de una lista de control; todos los elementos con rol interactivo tienen nombre; el contraste de cada pareja de colores del tema pasa WCAG AA en claro y en oscuro; Orca lee aquí la tarjeta («Copia a USB, 42 %, quedan unos 3 minutos») y anuncia el fin; Narrador y VoiceOver con el protocolo.

**Estado (paquete K, 2026-12-22).**

- **Traducción de Slint**: `crates/copyza-app/traducciones/english/LC_MESSAGES/copyza-app.po` (242 cadenas, las del paquete J incluidas; la carpeta se llama `english` y no `en` para que Slint no elija el inglés por su cuenta según el idioma del sistema: así una ventana sin idioma elegido, la de cada test, sale siempre en español, también en los runners en inglés), empaquetada en el binario con `with_bundled_translations` y **sin contexto por componente** (`DefaultTranslationContext::None`: la misma frase se traduce igual en todas partes y el `.po` no depende de los nombres de los componentes). El español es el original. Para regenerarlo tras añadir `@tr()`: `slint-tr-extractor --no-default-translation-context -d copyza-app -o /tmp/copyza-app.pot ui/*.slint ui/componentes/*.slint` (versión 1.19.1, `cargo install`) y `msgmerge -U traducciones/english/LC_MESSAGES/copyza-app.po /tmp/copyza-app.pot`; luego traducir las vacías.
- **Idioma** (`src/idioma.rs`): el de `ajustes.json` (`idioma`: `es` o `en`) o, si no hay, el del sistema con `sys-locale` (`es-*` → español; el resto, inglés). Slint elige solo una traducción al crear la ventana, pero se queda en el original si no la encuentra (un sistema en francés saldría en español), así que se elige siempre a mano con `select_bundled_translation`, con el mismo `Idioma` que reciben los textos de Rust. Se elige al abrir la ventana. **Selector en el panel de ajustes** (sección «K» de `ui/ajustes.slint` y `src/ajustes.rs`): el del sistema, español o inglés; se guarda en el acto y vale desde el siguiente arranque, como dice el panel (los textos de Rust se eligen al conectar la ventana: cambiar solo los de Slint en marcha mezclaría los dos idiomas). Los tests no eligen idioma y salen en español en cualquier máquina: el del sistema solo lo pone `ejecutar`.
- **Catálogo de Rust**: ya era bilingüe (copyza-vista `textos.rs` y cada módulo de copyza-app con su `match idioma`). `copyza-vista/tests/idiomas.rs` lee de las fuentes de copyza-core y copyza-io **todas** las variantes de los 13 enums que se traducen (estado, fase, operación, resultado, acción, motivo de la estrategia, clase de disco, etapa, tipo de error, sugerencia, decisión, qué limita y avisos, estos con y sin cifras; y, del paquete J, la resolución y el «al terminar» de los perfiles, los fallos del editor, la disponibilidad de los favoritos y el resumen de un perfil con todo) y exige para cada una un inglés distinto del español, sin palabras de la lista de control y distinto del de las demás variantes (si dos coinciden, una cayó en el brazo `_` de respaldo). Una variante nueva sin traducir hace fallar el test.
- **Lista de control** (`copyza_vista::textos::CONTROL_ESPANOL` y `parece_espanol`): unas 90 palabras del español que no existen en inglés (copia, fichero, quedan, de, la, que…) y las letras y signos propios (á, ñ, ¿, «…). La usan los dos tests de idiomas.
- **Recorrido en inglés** (`copyza-app/tests/idiomas.rs`): con la ventana real, el motor de verdad sobre ficheros temporales y la traducción inglesa: ventana vacía, nueva copia, vista previa con sus tres listas, la copia esperando tres conflictos con la tarjeta en los cuatro niveles, la confirmación de salir, el panel de conflictos, la copia terminada, una copia cancelada que sale como «sin terminar», el panel de ajustes con el editor de perfiles abierto y el historial (lista y detalle). En cada pantalla, ningún nombre, valor, descripción ni indicación accesible tiene palabras de la lista de control, y todo elemento con rol interactivo (botón, casilla, pestaña, campo, elemento de lista, imagen…) tiene nombre. Lo mismo, el nombre, en español.
- **Región viva** (`copyza_vista::anuncios::Anunciador`, puro, y `src/accesibilidad.rs`): un único texto de 1 px con `accessible-live-region: polite` (`VentanaPrincipal.anuncio`) fuera de los layouts. Anuncia el fin de cada tarea con su resultado («Copia a «USB»: completada.»), los errores nuevos (el primero enseguida y los siguientes juntos, como mucho uno cada 10 s) y los conflictos pendientes (igual agrupados y siempre al quedarse esperando decisiones). **Nunca el progreso**, ni el de una vista previa. Probado sin pantalla (`tests/anuncios.rs`, `tests/accesibilidad.rs`) y en el recorrido en inglés.
- **Contraste** (`copyza-app/tests/accesibilidad.rs`): cada color de texto sobre el fondo, la superficie y la superficie con el ratón encima ≥ 4,5:1; texto, texto secundario y acento sobre el acento suave (lo elegido) ≥ 4,5:1; el texto sobre el acento ≥ 4,5:1; el foco sobre todo lo que puede rodear ≥ 3:1; los bordes de campos y casillas ≥ 3:1 (token nuevo `borde-control`, WCAG 1.4.11; `borde` queda para las tarjetas); la barra frente a su pista ≥ 3:1. Para cumplirlo cambiaron tres colores: éxito y aviso en claro (`#147a3a`, `#955405`) y texto secundario en oscuro (`#aeaeb8`).
- **Foco visible**: el foco del botón principal y de una casilla marcada (fondo de acento) iba en el color del acento y no se veía; ahora va en el color del texto sobre el acento. En una opción elegida (Copiar o Mover), en el color del texto. **Orden del foco**: Slint lo sigue en el orden del árbol, que en todas las pantallas coincide con el visual (de arriba abajo y de izquierda a derecha); revisado a mano, no hay test (el backend de pruebas no dice qué elemento tiene el foco).
- **Reducir movimiento**: además del ajuste propio, el del sistema (`copyza_io::escritorio::movimiento_reducido`: portal de ajustes de XDG en Linux, `defaults read com.apple.universalaccess reduceMotion` en macOS, `SPI_GETCLIENTAREAANIMATION` en Windows), leído tras el primer fotograma en un hilo aparte. Slint 1.19 no lo expone a los `.slint` (solo lo usa para el desplazamiento inercial). Un test comprueba que cualquiera de los dos deja las tres duraciones del tema en 0 ms y que ninguna animación de los `.slint` usa una duración que no sea del tema.

**Protocolo con lector de pantalla** (manual; no bloquea la casilla):

1. Preparar: `LANG=en_US.UTF-8 copyza-app` para el inglés y sin `LANG` para el español. Lanzar una copia larga con `COPYZA_LIMITE=5000000 copyza-app ORIGEN DESTINO` (≈ 5 MB/s) a una carpeta con algún fichero que choque.
2. **Orca** (Linux, aquí): `orca` en marcha y la ventana con el foco. Con Tab hasta la tarjeta: Orca lee el grupo «Copia a «USB», 42 %, Quedan unos 3 min». La barra se lee como «Progreso de la copia, 42 %» y no habla sola mientras avanza. Tab recorre, en este orden, los niveles, Pausar, Cancelar e Historial; Espacio pausa con el foco en la tarjeta. Al llegar el primer conflicto, Orca dice sin mover el foco «… 1 conflicto espera tu decisión»; al terminar, «Copia a «USB»: completada.». En el panel de conflictos: cada fila se lee con su nombre y sus botones («Saltar «foto.jpg»»).
3. **Narrador** (Windows): lo mismo con Narrador (Ctrl+Win+Intro), Tab y Narrador+Flechas.
4. **VoiceOver** (macOS): lo mismo con VoiceOver (Cmd+F5), Tab y VO+Flechas. Anotar si AccessKit anuncia la región viva (es lo menos probado de Slint, §9).
5. Apuntar en `docs/benchmarks/protocolo.md` (sección del paquete L), por sistema: qué se leyó bien, qué no y la versión del lector.

Pendiente: las tres pasadas del protocolo.

### 7.L Medida y cierre

Tareas: `medir.py` del spike adaptado a `copyza-app` (arranque, memoria, CPU de la interfaz y del puente, fluidez, latencia) en `crates/copyza-app/medir/`; comparación de velocidad GUI frente a CLI con copyza-bench; sección «Interfaz» en `docs/benchmarks.md` con la tabla de §1; protocolo manual (§8.3); marcar las casillas de la Fase 3 en el plan solo con su medida o su prueba.

Criterios: cada fila de §1 con su cifra en este portátil y, para Windows y macOS, lo que diga el protocolo o «sin medir»; ninguna fila incumplida sin su explicación y su siguiente paso.

**Estado (paquete L, 2026-12-22).**

- **Medida** (`crates/copyza-app/medir/`): `medir.py` (Linux) lanza `copyza-app` en un sway sin pantalla con su propio bus de sesión (bandeja y notificaciones falsas de `humo/bandeja_falsa.py`) y carpetas temporales, para no robar el foco ni tocar nada del usuario; fases `arranque` (también en el escritorio de verdad con `--escritorio-real`), `reposo`, `copia` (niveles 1 y 2, con y sin «reducir movimiento»), `oculta`, `diez`, `cien`, `motor` (la misma copia con la CLI), `respuesta` y `velocidad` (GUI frente a CLI con copyza-bench y `copia_gui.sh`). `arranque.py` mide el arranque en Windows y macOS. La aplicación se instrumenta con `COPYZA_MEDIR=1` (`src/medir.rs`): marcas de primer fotograma, tareas terminadas, fluidez, y pulsar pausar, reanudar y cancelar todas para la respuesta; sin la variable, cada gancho es leer un `OnceLock`.
- **Cifras**: tabla de §1 completa en [benchmarks.md](../benchmarks.md#interfaz-fase-3), «Interfaz (Fase 3)». Cumplen: arranque (56-64 ms en caliente, 91 ms en frío), memoria en reposo (28 MiB) y con una copia (64 MiB), CPU oculta y en reposo (0,0 %), fotograma máximo (15 ms), intervalo, respuesta (pausa visible en ≤ 5 ms, cancelación terminada en ≤ 20 ms), velocidad en `pequenos` (98,7 % de la CLI) e idiomas. No cumplen, con causa y siguiente paso allí: CPU de la interfaz copiando (4,2 % en el nivel 1 y 7,1 % en el 2: dos fotogramas por entrega con el renderizador por software), memoria con 10 tareas (276 MiB: búferes del motor por tarea) y tras 100 copias (+48 MiB cerrando las tarjetas: arenas de glibc; +4 MiB con `MALLOC_ARENA_MAX=2`), `grandes` al 97,6 % de la CLI (por poco, coste fijo de la ventana), latencia p99 de 16 a 28 ms según la tanda (la señal de fotograma del compositor) y el binario (27,6 MiB frente a 20). Tiempo restante: lo del paquete B, decisión pendiente.
- **Protocolo**: caso 7 de [protocolo.md](../benchmarks/protocolo.md), una lista única P1-P11 con todo lo que queda a mano: arranque y memoria en Windows y macOS, bandeja (también en Waybar), notificaciones, suspensión impedida, expulsar el USB, suspender y apagar, soltar ficheros (Windows, macOS y X11), diálogos de `rfd` y portapapeles, favoritos con una memoria USB, Orca, Narrador y VoiceOver, y «reducir movimiento» del sistema.

## 8. Qué no se puede probar en la CI y cómo probarlo

### 8.1 En este portátil (Linux, Wayland, Hyprland)

Arranque, memoria, CPU y fluidez con `medir.py`; Orca; soltar ficheros desde Nautilus o Dolphin (Wayland y, con `WINIT_UNIX_BACKEND=x11`, XWayland); bandeja (Waybar muestra StatusNotifierItem); notificaciones (mako); `systemd-inhibit --list` durante una copia; expulsar una memoria USB.

### 8.2 En la CI

Solo compilar y las capas 1 y 2 de §5.1, más la prueba de humo opcional en `prueba-rama.yml`. Nada que necesite pantalla, GPU, D-Bus de sesión o un lector de pantalla.

### 8.3 Protocolo para las máquinas del usuario (Windows y macOS)

Una lista corta en `docs/benchmarks/protocolo.md` (sección nueva, la escribe L): arranque en caliente y en frío (el script imprime la mediana), memoria en reposo (Administrador de tareas: «Memoria (espacio de trabajo privado)»; Monitor de Actividad: «Memoria»), soltar ficheros desde el Explorador y el Finder, bandeja, notificación al terminar, suspensión impedida (`powercfg /requests`, `pmset -g assertions`), expulsar una memoria USB, Narrador y VoiceOver sobre la tarjeta y el panel de conflictos.

## 9. Riesgos

- **Arranque sin margen** (178-200 ms en el spike, con una ventana más simple). Mitigación: nada antes del primer fotograma salvo los ajustes y la fuente (§2.5); medir FemtoVG, Skia y software en el paquete A; recortar características; la medida de L decide. Si aun así no llega, se mide qué parte es la creación del contexto EGL y se prueba crear la ventana antes de cargar la fuente.
- **Soltar ficheros en Linux con Wayland**: winit 0.30 no lo implementa y Slint 1.19.1 no entrega los ficheros soltados desde fuera en ningún sistema (hay que engancharse a los eventos de winit con una API inestable). Mitigación: «Abrir…», pegar rutas y, en la Fase 4, «Copiar con Copyza» desde el explorador, que es la vía principal en Linux. Revisar cada versión nueva de Slint: si su backend entrega los ficheros a `DropArea`, se quita el gancho. Hecho en el paquete F: con `WAYLAND_DISPLAY` (y sin `WINIT_UNIX_BACKEND=x11`) la zona para soltar dice que ahí no se puede y ofrece «Abrir…» y «Pegar rutas» (Ctrl+V, que también entiende `text/uri-list`).
- **APIs inestables o internas de Slint** (`unstable-winit-030`, `i-slint-backend-testing`): pueden cambiar en cualquier versión. Mitigación: versión exacta (`=1.19.1`) y actualizar Slint a propósito, con su propio commit y las pruebas de humo.
- **Bandeja**: GNOME no la muestra sin extensión; en Windows, la notificación de un programa sin instalador puede no salir o salir como «PowerShell» (falta el AppUserModelID), y en macOS un binario sin paquete `.app` no puede pedir permiso de notificaciones. Mitigación: la ventana nunca depende de la bandeja (§2.5) y la identidad de la app llega con los instaladores de la Fase 7; hasta entonces, el protocolo lo anota.
- **Accesibilidad de Slint** más joven que la de un navegador: AccessKit en Windows y macOS no se ha probado con un lector real. Mitigación: protocolo con Narrador y VoiceOver al cerrar la ola 2, no al final, para tener tiempo de rodear lo que falle.
- **Tiempo de compilación en la CI** (+5-9 min por runner en limpio). Mitigación: `rust-cache`; si molesta, un job aparte para copyza-app que no bloquee a los demás.
- **Historial con varios procesos** (redb abre en exclusiva). Mitigación: abrir y cerrar en cada operación y fichero pendiente (§3.4), probado con dos procesos.
- **Alcance**: once casillas en cinco semanas. Mitigación: cada ola entrega algo usable; si hay que recortar, el nivel 3 y la exportación de eventos esperan a la Fase 6 (que es la que llena el nivel 3) y los perfiles pueden salir con solo los favoritos.
- **Volcados**: cualquier ventana real en un test o un `abort()` le sale al usuario como un crash. Mitigación: §5.2, revisado en cada integración.

## 10. Decisiones que tiene que tomar el usuario

1. **Subir el MSRV de 1.94 a 1.95**, que pide Slint 1.19. Recomendación: sí. La alternativa es Slint 1.18.1 (Rust 1.92), sin lo que se midió en el spike ni la bandeja y el arrastre de la 1.19.
2. **Admitir `GPL-3.0-only` y `Unlicense` en `deny.toml`**, para Slint (con su opción GPLv3) y `ksni`. Recomendación: sí. Consecuencia: el binario de la GUI, al combinar código «GPL-3.0 o posterior» con Slint «solo GPL-3.0», se distribuye en la práctica como GPL-3.0; el código de Copyza sigue siendo «o posterior», y la CLI no cambia. La alternativa, la licencia Royalty-free de Slint, obliga a enseñar «Made with Slint» y no la necesitamos.

Decididas aquí, con su motivo, por si el usuario prefiere otra cosa: una ventana con lista de tarjetas en lugar de una ventana por copia (§2.4); política `preguntar` por defecto en la GUI (§4.3); vista previa opcional y desactivada por defecto (§3.3); cerrar la ventana con copias la oculta en la bandeja (§2.5); Inter como tipografía (§6.2).

## 11. Fuera de la Fase 3 (y por qué)

- **Menú contextual del explorador, sustitución de la copia del Explorador y manejador de soltar en el icono**: Fase 4.
- **Detección real del cuello de botella y registro de decisiones del optimizador** (lo que llena el nivel 3): Fase 6; aquí `limita` es una heurística con el mismo campo.
- **Equipos emparejados como destinos**: Fase 5.
- **Espejo con vista previa obligatoria de borrados y copias programadas**: Fase 8; la vista previa de esta fase ya deja el formato del resumen.
- **Progreso en la barra de tareas o el Dock** y **actualizaciones automáticas**: Fase 7, con los instaladores.
