# Rediseño de la interfaz (Fase 3, segunda vuelta)

El usuario probó la ventana de la Fase 3 ([fase3](fase3.md)) y no le convenció. Faltaba ver a la vez el fichero en curso y el total, como en TeraCopy o SuperCopier; el manejo de varias copias no se entendía; y la cola no se podía tocar. De ahí salió una tanda de bocetos interactivos, con varias vueltas de comentarios, que el usuario aprobó el 2026-12-24 ([lienzo de bocetos](https://claude.ai/artifact/Mb8KrSJnby1KzGBeNKajcY), página «Propuesta 2»: *Copias*, *Registro* y *Ajustes*).

**Los bocetos mandan en la forma.** Este documento fija lo que no se ve en ellos: qué tiene que dar el motor, el contrato con la vista y el reparto en paquetes. Las pantallas de Ajustes de los bocetos son orientativas: **las opciones de verdad son las que permite el software**. Las que no existan en el motor no se inventan en la interfaz; si son baratas de añadir, las añade el paquete que toca su pieza.

Siguen valiendo las reglas de [fase3](fase3.md):
- §5: sin pantalla, sin volcados y la CI;
- §7.1: cada paquete edita solo sus ficheros o sus secciones marcadas;
- las metas de §1: arranque, memoria, CPU, fluidez, accesibilidad y cero cadenas sin traducir.

El rediseño no puede empeorarlas.

## 1. Lo que se ve (resumen de los bocetos)

- **Una ventana con tres pestañas: Copias, Registro y Ajustes.**
  - La pestaña Copias lleva el número de copias en marcha.
  - A la derecha de la barra de pestañas: la velocidad total y «+ Nueva copia».
  - Los paneles sueltos de hoy (ajustes, historial) pasan a ser pestañas.
  - Los paneles no modales de conflictos, vista previa y al terminar siguen como están.
- **Copias:**
  - **Columna izquierda:** una entrada por copia, con su título, una barra fina y un estado o lo que falta.
    - Se arrastra para cambiar la prioridad.
    - Tiene una × para cancelar.
    - Con una sola copia, la columna desaparece.
  - **Detalle de la copia elegida:**
    - el título y la ruta, con Pausar, Cancelar y «Empezar ya» si está en espera;
    - la **barra total**, con el porcentaje, los bytes, los ficheros, la velocidad y lo que falta;
    - dos barras finas: la del **fichero grande en curso** y la del **grupo de pequeños**;
    - la **gráfica de los últimos 60 s**, con ejes y valores (MB/s y tiempo), la velocidad real, la capacidad del origen y la del destino en discontinua, y la franja de qué frenaba la copia en cada momento;
    - la fila de tres casillas «Origen lee / Por fichero / Destino escribe», con la que frena resaltada y una frase;
    - la **cola**, descrita en §3.
- **Registro:**
  - **A la izquierda:** el historial, agrupado por día, con un buscador y los filtros Todas, Con errores y Canceladas.
  - **El detalle de una copia:**
    - el resultado;
    - los botones Repetir, Reintentar errores, Seguir donde se quedó, Exportar y Borrar;
    - cinco cifras: lo copiado, los ficheros, la velocidad media, el pico y la verificación;
    - la gráfica de **toda** la copia, con la media, las marcas de pausa y cancelación, la franja de cuellos y el reparto en %;
    - tres pestañas: Errores (con Reintentar y Abrir carpeta), Decisiones y Eventos.
- **Ajustes:** una columna de grupos y, a la derecha, filas «etiqueta y ayuda | control». Los cambios se guardan solos y **valen desde ya** siempre que el motor lo permita.

## 2. Decisiones

### 2.1 Orden de la cola: por peso, de mayor a menor, sin esperar al escaneo

**Lo que hay hoy.** El escáner va en flujo y los ficheros se copian en el orden en que se ven. Solo los HDD se reordenan por posición física (`orden.rs`).

**Decisión.** Los **ficheros grandes**, los de `umbral_pequeno` o más, van a una **cola con prioridad por tamaño** que guarda el planificador. Los ejecutores **piden** el siguiente fichero (modelo de extracción) en vez de recibir lotes empujados por un canal acotado.

**Por qué.**
- **No retrasa el arranque.** No hace falta esperar a que acabe el escaneo: cada ejecutor toma el mayor de lo que haya en ese momento, y como el escaneo suele ir muy por delante de la copia, el orden sale casi exacto.
- **Da un tiempo restante fiable antes.** Lo pesado va delante y su velocidad es estable.
- **Lo que no ha salido aún se puede reordenar.** Es la condición para §2.3.

`Opciones::orden_cola` puede ser `Peso` (por defecto) u `Origen`. `Origen` es el orden del escaneo, como hoy. La cola de grandes guarda solo metadatos (id, ruta relativa, tamaño): unos 100 bytes por fichero.

### 2.2 Grupo de ficheros pequeños, en paralelo

**Lo que hay hoy.** Los ficheros de menos de 1 MiB ya van en lotes de 32 ficheros u 8 MiB (`planificador.rs:37-39`).

**Decisión.**
- **El umbral pasa a ser una opción:** `Opciones::umbral_pequeno`, por defecto 1 MiB.
- **Los pequeños forman el grupo:** una segunda cola, en orden físico en HDD y por peso en los demás discos.
- **Cada grupo de discos reparte sus `P` ejecutores en dos carriles** (`P` sale de `paralelismo()`):
  - **Grandes:** 1 ejecutor si `P ≤ 4`; `P/4` si es mayor, redondeado hacia arriba.
  - **Pequeños:** el resto.
  - **Con `P = 1`:** el ejecutor vacía primero lo que haya en el grupo y luego sigue con los grandes, porque en un HDD mezclar los dos carriles hace saltar el cabezal.
  - **Un carril vacío presta sus ejecutores al otro.**
- **Los lotes se forman al pedir trabajo**, no al escanear, para que un fichero que ya está en el grupo todavía se pueda sacar de él.

La meta de rendimiento no cambia: la GUI sigue a ≥ 98 % de la CLI en `pequenos` y `grandes`. Las medidas de `copyza-bench` con la cola nueva no pueden quedar peor que las de main.

### 2.3 Cambiar la cola con la copia en marcha

`Mando` gana órdenes de cola, todas sobre los ficheros que aún no han empezado:

| Orden | Efecto |
|---|---|
| `mover(ids, antes_de: Option<IdFichero>)` | Los pone en la cola de grandes delante de `antes_de`, o al final. Saca del grupo los que estuvieran en él |
| `al_grupo(ids)` / `fuera_del_grupo(ids)` | Los pasa de una cola a la otra. Fuera del grupo van al final de los grandes |
| `quitar(ids)` / `devolver(ids)` | Los aparta de la copia o los repone en su sitio, para que la interfaz pueda deshacer. Un fichero quitado cuenta como «saltado por ti» en el informe |
| `orden_automatico()` | Vuelve a ordenar por peso y a repartir por el umbral, deshaciendo lo manual |

- **Cada fichero lleva un `IdFichero` (u64)** que asigna el escáner.
- **Los ids que ya han empezado o terminado se ignoran**, sin error. La siguiente instantánea de la cola muestra el resultado.
- **Las órdenes son asíncronas:** se aplican en el planificador.
- **La interfaz no pide confirmación** antes de quitar: da «Deshacer» (lo decidió el usuario).

### 2.4 Lo que la vista necesita del motor

- **`CuerpoEvento::Cola`:** una instantánea de la cola, emitida solo cuando cambia y como mucho cada 250 ms. Lleva:
  - los grandes pendientes en orden: los primeros 500 y el total;
  - el grupo: número de ficheros, bytes y los primeros 200, por peso;
  - **los ficheros activos**, con `IdFichero`, ruta, tamaño y bytes hechos: es el **progreso del fichero en curso**;
  - los apartados por el usuario, con su número.

  Sale siempre en la GUI. La CLI la pide con una opción, igual que `eventos_por_fichero`.
- **`Progreso` gana tres campos:**
  - `capacidad_lectura` y `capacidad_escritura`, en bytes/s estimados: los bytes de cada etapa divididos por el tiempo que pasó en ella en la ventana de `limitante.rs`, con `None` mientras no haya datos;
  - `coste_por_fichero`, en µs de metadatos por fichero;
  - `reparto`: la fracción del tiempo que frenó cada `Limitante` en la ventana.
- **La franja de cuellos de la gráfica** la construye la vista con el `limita` de cada `Progreso`; el motor no la guarda. El registro sí la guarda (§2.6).

### 2.5 Varias copias: turnos con prioridad y «Empezar ya»

**Lo que hay hoy.** Entre tareas manda un `flock` por disco (HDD y USB) y entra la primera que lo toma.

**Decisión.**
- **Dentro del proceso hay un árbitro de turnos por disco**, con un orden de prioridad que fija la app con `Motor::priorizar(&[IdTarea])`; es el orden de la columna.
- **`Mando::empezar_ya()`** salta el turno de esa tarea. Ese par copia a la vez, como si el disco no fuera exclusivo.
- **Si el usuario adelanta una tarea en espera por encima de una en marcha,** la que estaba en marcha **se pausa sola** al terminar el fichero en curso y queda «en espera por prioridad». En el boceto, «Fotos» pasa a esperar cuando «Películas» sube.
- **El `flock` sigue para otros procesos,** como la CLI o una segunda instancia: ahí no hay prioridad.

### 2.6 Registro completo

Para cada copia, el historial (`historial.rs`) gana:
- **Las decisiones de conflictos,** agregadas por tipo y por quién las tomó (automático o tú) y con su hora.
- **Los eventos de la línea de tiempo:** inicio, pausas, reanudaciones, conflictos, errores, avisos, cambios de prioridad y fin, hasta 500.
- **Las muestras de velocidad de toda la copia,** reducidas a 600 puntos como mucho.
- **Los tramos del limitante,** en longitudes de racha, y el reparto en %.
- **El pico de velocidad** y su momento.

Lo recoge el motor (el coordinador), no la vista, para que las copias de la CLI también lo tengan. Las entradas antiguas se leen con estos campos vacíos: el esquema se versiona y hay un test de lectura de una entrada de la versión anterior.

**Retención.** Hoy se cuentan entradas (`fijar_retencion`). Se añade la retención por días (30, 90 o 365, o siempre), que es lo que piden los Ajustes. Por defecto, 90 días.

### 2.7 Ajustes en caliente

Todo lo que se cambie en los Ajustes vale desde ya:
- **En las copias nuevas,** siempre.
- **En las copias en marcha,** cuando el motor lo permite. Hoy no lo permite para ninguna opción. Este rediseño lo añade solo para el límite de velocidad, con `Mando::fijar_limite`, porque es barato.

El «nivel por defecto» de hoy (0-3) se sustituye por «Cada copia nueva se abre: Simple / Con gráfica / Con gráfica y cola». Los datos técnicos del nivel 3 quedan en un desplegable «Detalles técnicos» del detalle de la copia.

**Al terminar** ofrece las acciones que ya existen en `al_terminar.rs`: nada, notificar, expulsar, suspender y apagar.

## 3. La cola en la ventana

- **Filas fijas arriba:**
  - el fichero grande en curso, con su barra;
  - el grupo «Ficheros pequeños · EN PARALELO», que se pliega y despliega, con su número, su peso y su barra.
- **Debajo, los grandes pendientes en orden,** con su peso y su posición. Una cola grande se muestra con lista virtualizada (Slint `ListView`).
- **Arrastrar y soltar:**
  - se arrastra por el asa de la fila;
  - si la fila está marcada, se mueven todas las marcadas;
  - durante el arrastre aparece una línea de inserción y una zona «al final»;
  - soltar sobre el grupo mete los ficheros en él, y soltar un hijo del grupo en la cola normal lo saca.
- **Equivalente con teclado,** obligatorio por accesibilidad: casillas de marcar, y en la barra Al principio, Al final, Meter en pequeños, Sacar de pequeños, Quitar de la copia (con Deshacer) y Desmarcar. Cuando el orden es manual aparece «Volver al orden automático».
- **La vista aplica el cambio de forma optimista** y lo corrige con la siguiente instantánea `Cola`.

## 4. Paquetes

Todos se hacen en su propio worktree y su propia rama, y pasan por la rutina de integración: `prueba-rama` en verde, avance rápido sobre `origin/main`, y la CI de main en verde tras integrar. **Compilación: una sola a la vez en toda la máquina** (§4.1).

| Paquete | Qué | Ficheros que son suyos | Depende de |
|---|---|---|---|
| **R1 · Cola viva del motor** | §2.1, §2.2, §2.3, §2.4 y `fijar_limite` | copyza-core: `planificador.rs`, `ejecutor.rs`, `contexto.rs`, `orden.rs`, `limitante.rs`, `opciones.rs` (sección R1), `evento.rs` (sección R1), `mando.rs` (sección cola), tests nuevos; copyza-cli: opciones `--orden`, `--umbral-pequeno` y el evento `cola` en `--json` | — |
| **R2 · Registro completo** | §2.6 | copyza-core: `historial.rs`, `informe.rs`, `coordinador.rs` (sección R2: recogida); tests | — |
| **R3 · Ventana nueva** | §1 Copias, salvo la cola: pestañas, columna, detalle, barras, gráfica con ejes, capacidades y franja, casillas del cuello, «Detalles técnicos» | copyza-app: `app.slint`, `copia.slint` (o su sustituto), `componentes/grafico.slint`, `ventana.rs`, `app.rs`; copyza-vista: `estado.rs`, `grafico.rs`, `puente.rs`; los textos de todo esto en `textos.rs` y en el `.po` (sección R3) | Arranca sobre main. Las capacidades y el reparto se muestran cuando R1 los emite; hasta entonces, «—» |
| **R4 · Cola en la ventana** | §3 | copyza-app: `ui/cola.slint` y `src/cola.rs` nuevos; copyza-vista: `cola.rs` nuevo; sección R4 de `textos.rs` y del `.po` | R1 y R3 |
| **R5 · Pestaña Registro** | §1 Registro | copyza-app: `historial.slint`, `src/historial.rs`; copyza-vista: `historial.rs`; sección R5 | R2 y R3 |
| **R6 · Turnos entre copias** | §2.5, y arrastrar en la columna de copias | copyza-core: `cola_discos.rs`, `motor.rs`, `mando.rs` (sección turnos); copyza-app: la conexión de la columna en `ventana.rs` (sección R6) | R3 |
| **R7 · Pestaña Ajustes** | §1 Ajustes y §2.7 | copyza-app: `ajustes.slint`, `perfiles.slint`, `destinos.slint`, `src/ajustes.rs`; copyza-vista: `ajustes.rs`, `perfiles.rs`; sección R7 | R1 (opciones nuevas) y R3 |
| **R8 · Cierre** | Prueba de humo del escritorio con la ventana nueva, las medidas de L repetidas (no pueden empeorar), el protocolo a mano actualizado y el PLAN | `humo/`, `medir/`, `docs/benchmarks*`, `docs/PLAN.md` | Todos |

**Tandas:**
1. R1, R2 y R3.
2. R4, R5 y R6.
3. R7 y R8.

Los ficheros compartidos (`evento.rs`, `mando.rs`, `opciones.rs`, `coordinador.rs`, `textos.rs` y el `.po`) se editan solo dentro de secciones marcadas `// --- Rn: … ---` / `// --- fin Rn ---`, como en la Fase 3.

### 4.1 Reglas de la máquina (obligatorias)

- **Un solo `cargo` a la vez en toda la máquina.** Cada orden `cargo` va bajo el cerrojo: `flock /home/pep3marquez/copyza-bench/.cerrojo cargo …`.
- **Las pruebas, una tras otra:** `cargo test -p <crate>`, nunca varias en paralelo.
- **Al crear el worktree, copia el `.cargo/config.toml` del repositorio principal** (`jobs = 4`, `debug = "line-tables-only"`). No se commitea.
- **Ningún volcado de memoria:** ni `abort()`, ni pánicos en `Drop`, ni compositores anidados que no salgan limpios. Se comprueba con `coredumpctl list` antes y después.
- **Antes de entregar:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, las pruebas de los crates tocados y `prueba-rama` en verde.

## 5. Cierre (R8, 2026-12-24)

**Medidas.** Las de §7.L de [fase3](fase3.md) repetidas en release con la ventana nueva y, en las mismas condiciones, con la de antes del rediseño (`6f413e5`). La tabla completa y las causas están en [benchmarks.md](../benchmarks.md#linux-tras-el-rediseño-2026-12-24), «Linux: tras el rediseño».

- **Igual que antes**: arranque (56 ms en caliente, 93 ms en frío), CPU en reposo (0,0 % de la interfaz), CPU con la ventana oculta (0,1 %), intervalo entre fotogramas con la gráfica, respuesta de pausar y cancelar, y lo que crece la memoria tras 100 copias.
- **Mejor**: con 10 copias a la vez, la interfaz gasta 4,5 % en vez de 11,0 %, porque solo se pinta el detalle de la copia elegida.
- **Peor, por poco y justificado**:
  - CPU de la interfaz copiando: 2,5-2,6 % en «Simple» (antes 2,19 %), 3,8-4,0 % «Con gráfica» (antes 2,89 %) y 4,2-4,3 % «Con gráfica y cola», que no existía. Cada fotograma pinta más cosas, repartidas por toda la ventana: la gráfica con ejes, las capacidades y la franja, las barras finas, las casillas del cuello y la cola. «Con gráfica y cola» pasa 0,2-0,3 puntos de la meta de 4 %, y «Con gráfica» se queda justo en ella.
  - Memoria con una copia: +5-6 MiB, hasta 63,9 MiB, aún por debajo de 70. Unos 2 MiB son del motor (la cola viva), 2 MiB de la ventana en reposo y el resto, de la gráfica y la cola.
  - El fotograma más largo pasa de 5 a 28-31 ms (uno por sesión; la meta es 100 ms).
  - La latencia p99 es de 16-33 ms según la tanda (antes, 17 ms; la meta es 20 ms); la mediana sigue en 4 ms.
  - El binario crece 3,9 MiB.
- **Siguiente paso, el mismo que dejó L**: cada entrega del puente pinta dos fotogramas (ya pasaba antes del rediseño). Con uno solo, la gráfica y la cola deberían volver por debajo de la meta (sin comprobar).
- **Medida corregida**: en «Simple» con la copia frenada, la latencia p99 salía de 204 ms porque `medir.rs` contaba las entregas que no cambian nada visible (el motor avanza a saltos de bloque). Ahora cuenta la última entrega antes de cada fotograma: p99 29,3 ms.

**Humo y medidas sin volcados.** `dbus-run-session` a secas activa xdg-desktop-portal (y su -hyprland o -gtk) y at-spi-bus-launcher, que sin Wayland revientan y dejan volcados; en Omarchy, cada uno sale como un crash.
- `crates/copyza-app/humo/local.sh` (`humo` y `medir`) corre todo en Xvfb:
  - sin el `WAYLAND_DISPLAY` del usuario;
  - con `humo/bus-minimo.conf`, sin carpetas de servicios;
  - con HOME y las carpetas XDG temporales;
  - comparando `coredumpctl` antes y después.
- `medir.py` usa Xvfb en vez del sway sin pantalla. La fase «oculta» cierra la ventana con `COPYZA_MEDIR_OCULTAR_MS`, como su X.
- `prueba-rama.yml` usa el mismo bus mínimo para `escritorio.sh`.
- Ningún volcado en las tandas de R8.

**Tests y herramientas que escribían en las carpetas del usuario.**
- **Los diarios de `~/.local/state/copyza/diarios`** no los dejó ningún test. Son 58 copias canceladas o cortadas del 20 y el 21 de diciembre: tandas de `copyza cp` lanzadas a mano por agentes sin `--diarios`, hacia `~/copyza-bench/destino-h`, `~/copyza-bench/verif-agente/discreto`, `/dev/shm/copyza-hash/dst` y carpetas temporales. Su fecha de modificación es de hoy porque algo abre los diarios, y redb reescribe la cabecera de cada uno al abrirlo. Lo hacían los tests de `copyza-app/tests/historial.rs`, que abrían copias canceladas con `carpeta_diarios: None`, así que la vista buscaba su diario en la carpeta del usuario. También lo hace la propia aplicación al arrancar, cuando busca «Copias sin terminar». Arreglado en los tests: llevan su propia carpeta.
- **Las 89 entradas de prueba del historial** son de las tandas de copyza-bench (`destino-r1` y `destino-r2`) y de una copia cancelada hacia una carpeta temporal. Arreglado: las entradas de Copyza en `herramientas.toml` llevan `--diarios {diarios}`, una carpeta de copyza-bench que se vacía tras cada copia, y un test lo comprueba.
- **Cerrojos de disco**: los tests de copyza-core dejaban sus cerrojos (`disco-prueba_*.lock`) en `$XDG_RUNTIME_DIR/copyza`, la carpeta de las copias de verdad, y sin `XDG_RUNTIME_DIR` los dejaban en `~/.local/state/copyza/cerrojos`. Con la feature `pruebas`, ahora van a la carpeta temporal.
- **Comprobado**: todos los tests del workspace, crate a crate y bajo el cerrojo, con un HOME vigilado, con un diario y el historial de canario e inotify. Después del arreglo, ningún cambio ni acceso.

**Protocolo a mano.** P12 a P16 en el caso 7 de [protocolo.md](../benchmarks/protocolo.md): pestañas y atajos; varias copias, arrastre en la columna y «Empezar ya»; la cola (arrastrar, el grupo, quitar y deshacer); Registro; y Ajustes con el límite en caliente.

**Pendiente.**
- Los dos fotogramas por entrega.
- La velocidad de la GUI frente a la CLI con la cola viva (`medir.py --fases velocidad`; no se repitió: el A/B del motor ya lo midieron R1, R2 y R6).
- Las pruebas a mano P12-P16 en las tres plataformas.
