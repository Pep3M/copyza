# Spike de interfaz: Tauri 2 frente a Slint

Fase 0 del [plan](../PLAN.md): «la misma ventana de progreso en Tauri 2 y en Slint. Medir arranque, memoria y fluidez, y decidir». Medido el 2026-12-19.

**Recomendación: Slint.** Es la única de las dos que cumple los objetivos del plan (arranque de la ventana < 200 ms, memoria en reposo < 60 MB). Gasta cinco veces menos CPU mientras se actualiza y no depende de WebKitGTK en Linux. Lo que cuesta: un diseño pulido da más trabajo y no se aprovecha lo que ya se sabe de React. Los motivos están en la [recomendación](#recomendación).

## Qué se construyó

Dos proyectos de Cargo independientes con la misma ventana:

- [`spikes/gui-tauri`](../../spikes/gui-tauri): Tauri 2.13.1 (tauri-build 2.8.1). El frontend es HTML, CSS y JS plano en un solo `index.html`, sin framework ni bundler, para no penalizar a Tauri con el peso de un framework. Se compila con `cargo build`: la característica `custom-protocol` mete `ui/` dentro del binario.
- [`spikes/gui-slint`](../../spikes/gui-slint): Slint 1.19.1 con sus características por defecto: backend winit y renderizador FemtoVG (OpenGL ES).

La ventana es la de copia de **nivel 1**: título, porcentaje grande, barra de progreso, velocidad, «ficheros x de y», tiempo restante, fichero actual y los botones Pausar/Reanudar y Cancelar. Lleva un desplegable «Detalles» que abre el **nivel 2**, con un gráfico de área de la velocidad de los últimos 10 s (200 puntos) y los bytes copiados. Usa números tabulares, tema claro u oscuro según el sistema, una sola tipografía y un color de acento. El tamaño es fijo: 480 × 236 px y 480 × 404 px con el nivel 2.

Un **simulador** en Rust ([`sim.rs`](../../spikes/gui-slint/src/sim.rs), el mismo fichero en los dos spikes) emite un evento de progreso cada 50 ms desde su propio hilo, como hará el motor por un canal. Cada evento lleva los textos ya formateados y la marca de tiempo de emisión. En Slint, el hilo entrega el evento al bucle de la interfaz con `upgrade_in_event_loop`. En Tauri, con `emit_to` hacia la página.

| Slint (nivel 1) | Tauri (nivel 1) |
|---|---|
| ![Slint, nivel 1](img/slint-oscuro-nivel1.png) | ![Tauri, nivel 1](img/tauri-oscuro-nivel1.png) |

| Slint (nivel 2) | Tauri (nivel 2) |
|---|---|
| ![Slint, nivel 2](img/slint-oscuro-nivel2.png) | ![Tauri, nivel 2](img/tauri-oscuro-nivel2.png) |

Las dos ventanas salen prácticamente iguales, píxel arriba o abajo. Las capturas están en tema oscuro porque es el del sistema; ninguna de las dos necesitó configuración para detectarlo. No se capturó el tema claro: para comprobarlo había que cambiar la preferencia del escritorio del usuario. `GTK_THEME=Adwaita:light` no le cambia `prefers-color-scheme` a WebKitGTK.

### Números tabulares: el primer escollo de Slint

Slint 1.19 no deja activar rasgos OpenType: no tiene `font-feature-settings` ni equivalente a `tnum`. La fuente del sistema, Adwaita Sans (derivada de Inter), trae cifras proporcionales, así que en Slint los números «bailaban». Se resolvió con [`spikes/fuente/congelar_tnum.py`](../../spikes/fuente/congelar_tnum.py): el script crea una copia de Adwaita Sans (OFL 1.1) con las cifras tabulares fijadas por defecto y la recorta a latín (249 KB). Las dos ventanas usan ese fichero para que la comparación sea justa. Tauri no lo necesitaría: le basta `font-variant-numeric: tabular-nums`. En Copyza habrá que distribuir una fuente propia de todos modos, para que se vea igual en los tres sistemas, y este paso irá en su preparación.

## Método

Máquina: Linux 7.3 (Omarchy/Arch), Hyprland 0.57.2 en Wayland, 16 hilos, 27 GB de RAM, GPU AMD con Mesa 26.3 (radeonsi). WebKitGTK 2.54.3 y GTK 3.24.52. Rust 1.100.1. Todo se compiló con `CARGO_BUILD_JOBS=4` y perfil release (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, como en el workspace raíz).

El script [`spikes/medir.py`](../../spikes/medir.py) automatiza todo:

- **Arranque**: se toma la hora (`time.time_ns()`) justo antes del `Popen` y se resta de la marca `PRIMER_FOTOGRAMA` que imprime la propia app:
  - En Slint, la primera llamada al *rendering notifier* con `AfterRendering`, justo antes del `present` de la superficie.
  - En Tauri, dos `requestAnimationFrame` seguidos después de cargar la página y la fuente y de suscribirse a los eventos. La página envía su hora (`performance.timeOrigin + now()`) por `invoke`.

  Las apps imprimen también `INICIO_MAIN` (la hora en la primera línea de `main`). Se hacen 10 lanzamientos **en caliente** y 10 **en frío**, y se da la mediana. «En frío» significa que antes de cada lanzamiento se expulsan de la caché de páginas, con `posix_fadvise(DONTNEED)`, el binario y todas las bibliotecas y ficheros que mapea el árbol de procesos (recogidos en las sesiones anteriores).
- **Memoria**: RSS y PSS sumando `/proc/<pid>/smaps_rollup` de todo el árbol de procesos. En Tauri, el árbol incluye `WebKitWebProcess` y `WebKitNetworkProcess`; no apareció ningún `WebKitGPUProcess`. Se mide en **reposo** (la app arranca en pausa, en el nivel 1 y sin eventos, y se lee a los 8 s) y **durante la animación** (nivel 2 abierto y eventos a 20 Hz, leído tras 13 s). Se hacen 3 sesiones y se da la mediana.
- **CPU**: `utime + stime` del árbol en una ventana de 10 s con la animación a 20 Hz (o de 5 s en reposo), expresado en % de un núcleo. Se mide aparte el compositor (Hyprland), que hace la composición final: sin ninguna app gasta un 3,4-3,6 %.
- **Fluidez**: cada app registra los fotogramas que pintan un cambio y la latencia desde la emisión del evento en Rust hasta ese fotograma. En Slint, con el *rendering notifier*; en Tauri, con un `requestAnimationFrame` por evento. Al salir imprime los percentiles.
- **Tamaño del binario**: el ejecutable release, ya sin símbolos.
- **Compilación limpia**: `cargo build --release -j 4` en un directorio `target` vacío, con las dependencias ya descargadas.

Se hicieron **dos tandas completas**. La tabla da las medianas de cada tanda («tanda 1 / tanda 2») cuando difieren.

## Medidas

| | **Slint 1.19** | **Tauri 2.13** | Objetivo |
|---|---|---|---|
| Arranque en caliente (mediana) | **200 / 178 ms** | 651 / 668 ms | < 200 ms |
| Arranque en frío (mediana) | **286 / 372 ms** | 948 / 947 ms | |
| Del lanzamiento a `main` (caliente / frío) | 5 / 24-29 ms | 65-70 / 216-223 ms | |
| Memoria en reposo, PSS | **55 MiB** | 195 MiB | < 60 MB |
| Memoria en reposo, RSS | 93-94 MiB | 374 MiB | |
| Memoria durante la animación, PSS / RSS | 54 / 92 MiB | 218 / 398 MiB | |
| Procesos | 1 | 3 (app + WebKitWebProcess + WebKitNetworkProcess) | |
| CPU en reposo (en pausa) | 0,0 % | 0,2 % | |
| **CPU con actualización a 20 Hz** (nivel 2) | **3,7 %** | 18,3-18,5 % | |
| CPU del compositor durante la animación (sin app: 3,5 %) | 6,0-6,5 % | 6,5-6,7 % | |
| Fotogramas con cambios | 20,1 por s | 20,0 por s | 20 |
| Intervalo entre fotogramas p50 / p99 / máx. | 50,0 / 51 / 52 ms | 34-62 / 67 / 68 ms | 50 ms |
| Latencia evento → fotograma p50 / p99 | **1,2 / 2,5 ms** | 8-23 / 18-34 ms | |
| Binario release (sin símbolos) | 18,5 MiB | **6,1 MiB** | |
| Bibliotecas dinámicas que carga | 13 | 144 | |
| Crates en el árbol de dependencias | 360 | 254 | |
| Compilación limpia release con `-j 4` | 559 s | **392 s** | |

Datos en bruto: [`spikes/resultados/`](../../spikes/resultados/). Se repite con `python3 spikes/medir.py --salida resultados.json`; el árbol de accesibilidad se vuelca con `spikes/arbol_a11y.py <pid>`.

### Lectura de las medidas

- **Arranque.** Slint ronda el objetivo en caliente (178-200 ms), pero aún sin margen. Casi todo el tiempo se va después de `main` (llega en 5 ms), en crear la superficie Wayland y el contexto EGL de Mesa y en el primer pintado. Tauri tarda más de tres veces el objetivo: solo en enlazar sus 144 bibliotecas tarda 65-70 ms antes de `main`, y luego tiene que lanzar el proceso web, cargar la página y su JS y hacer la primera ida y vuelta IPC. En frío, Tauri llega a ~950 ms porque libwebkit2gtk y libjavascriptcoregtk pesan decenas de MB y hay que leerlos del disco.
- **Memoria.** En Slint, el RSS de 93 MiB engaña: ~48 MiB son libLLVM y libgallium (el controlador OpenGL de Mesa para AMD), que se comparten con cualquier otro programa OpenGL. Por eso la PSS se queda en 55 MiB. Lo propio de la app son ~31 MiB: 11 del binario, 11 de heap y 9 anónimos. En Tauri, cada uno de sus tres procesos carga WebKit y el proceso web suma 125 MiB de PSS durante la animación: el objetivo de 60 MB queda fuera de alcance.
- **CPU.** Es la diferencia que más se notará en el producto. Cada evento de Tauri se serializa a JSON, se inyecta en la página con `eval`, lo ejecuta JavaScriptCore, el DOM recalcula estilos y diseño y se compone en otro proceso. Slint cambia unas propiedades y repinta. En una copia de 20 minutos en un portátil, 18 % frente a 4 % de un núcleo se nota en la batería, y además le quita CPU al hash y a la compresión del motor.
- **Fluidez.** Las dos llegan a 20 fotogramas por segundo y se ven fluidas a simple vista. Slint, además, es regular: cada fotograma sale a 50 ms ± 1 ms del anterior, con 1-3 ms de latencia. En Tauri, los fotogramas caen en múltiplos del refresco del compositor (34 o 67 ms) y la latencia oscila entre 8 y 34 ms. A 20 Hz no molesta, pero esa irregularidad aflorará en animaciones continuas, como un gráfico que se desplaza suavemente.
- **Binario y compilación.** Aquí gana Tauri, porque el motor web lo pone el sistema (WebKitGTK en Linux, WebView2 en Windows y WKWebView en macOS). Los 18,5 MiB de Slint incluyen dos renderizadores (FemtoVG y software), AccessKit con zbus y la bandeja del sistema. Ajustando las características se puede recortar, y aun así pesa mucho menos que tener que empaquetar WebKitGTK en una AppImage o un Flatpak (más de 100 MB).

## Comparación cualitativa

| Aspecto | Slint | Tauri 2 |
|---|---|---|
| **Diseño pulido** | DSL declarativo propio con *live preview* (LSP y `slint-viewer`), animaciones y estados integrados, `Path` con órdenes SVG para el gráfico. Sin rasgos OpenType (tabulares, ligaduras), así que hay que preparar la fuente. Hay menos recursos hechos: gráficos, iconos y componentes se dibujan a mano. La calidad del texto depende del renderizador; Skia es mejor, pero pesa más | Todo CSS: rasgos tipográficos, sombras, desenfoque, transiciones e inspector web. Se reutilizan React y todo el ecosistema de gráficos. Es lo más rápido para llegar a algo bonito |
| **Accesibilidad** | AccessKit: UIA en Windows, NSAccessibility en macOS y AT-SPI en Linux. Comprobado con AT-SPI: el lector ve la ventana, los textos, la barra de progreso y los tres botones con su acción. En Linux solo se registra cuando hay un lector activo (`org.a11y.Status IsEnabled`). La cobertura es más joven que la de un navegador | La del motor web, madura: roles ARIA, `aria-expanded`, `progressbar` con su valor. Comprobado con AT-SPI: título, barra con valor y botones con su acción |
| **Bandeja del sistema** | `SystemTrayIcon` integrado en 1.19, con menú (StatusNotifierItem en Linux) | Integrada (`tray-icon`). En Linux necesita libayatana-appindicator |
| **Notificaciones** | No trae: se usa `notify-rust` (Linux y macOS) y `winrt-notification` / `tauri-winrt-notification` (Windows) | Plugin oficial `notification` |
| **Arrastrar y soltar** | `DragArea`/`DropArea` con `data-transfer` en 1.19. Falta comprobar que acepta soltar ficheros del explorador en los tres sistemas | Eventos de soltar ficheros integrados y probados en los tres sistemas |
| **Otros nativos** | Menús nativos en macOS. Atajos, ventana única y actualizaciones, con crates aparte | Plugins oficiales: atajos globales, ventana única, arranque automático, actualizador firmado, diálogos |
| **Rendimiento entre plataformas** | El mismo código y el mismo renderizador en todas: pocas sorpresas | Tres motores distintos. En Linux, WebKitGTK es el más lento y el que más diferencias visuales tiene (riesgo ya anotado en el plan). Hay fallos conocidos con DMA-BUF en algunas GPU que obligan a usar `WEBKIT_DISABLE_DMABUF_RENDERER=1` |
| **Distribución en Linux** | Un binario que depende de libc, fontconfig, freetype y OpenGL o Vulkan: fácil en AppImage, Flatpak, .deb y AUR | Depende de webkit2gtk-4.1 del sistema: bien en .deb, RPM y AUR, pesado en AppImage y Flatpak (runtime GNOME) |
| **Licencia** | `GPL-3.0-only OR Slint-Royalty-free-2.0 OR Slint-Software-3.0`. **Encaja con Copyza** (GPL-3.0-or-later): bajo la opción GPLv3, el código propio de Copyza sigue siendo «or later» y el binario combinado se distribuye bajo GPLv3. La licencia Royalty-free 2.0 también permite apps de escritorio gratis, a cambio de mostrar la atribución («Made with Slint» o el widget `AboutSlint`), y deja abierta una posible relicencia futura | MIT o Apache-2.0: compatible sin matices |
| **Madurez** | 1.x estable desde 2023, con API estable dentro de 1.x y versiones cada pocas semanas. La mantiene una empresa (SixtyFPS GmbH) y la comunidad es más pequeña | 2.x estable desde octubre de 2024, con una comunidad muy grande. Tauri 3 ya está en alfa (3.0.0-alpha.7), así que habrá una migración en algún momento |
| **Compilación** | Más lenta en limpio (559 s) y con LTO ~2 min por cambio en release. En debug es rápida | Más rápida (392 s) y el frontend se recarga sin recompilar |

### Riesgos

- **Slint**: depende de una empresa pequeña, aunque las versiones ya publicadas siguen siendo GPLv3 pase lo que pase. Habrá que resolver a mano cosas que en la web vienen hechas (fuente con tabulares, gráficos, notificaciones). La accesibilidad y el arrastrar y soltar de ficheros hay que validarlos en Windows y macOS. Y el arranque está justo en el límite de 200 ms, sin margen.
- **Tauri**: incumple los dos objetivos medibles por un factor de 3 a 4 en Linux, y no se arregla optimizando el frontend: es el coste de arrancar WebKit. Hay tres motores web distintos que probar y una migración a Tauri 3 en el horizonte.

## Recomendación

**Elegir Slint para copyza-app.** Motivos, por orden:

1. **Cumple los objetivos del plan y Tauri no.** Slint arranca en 178-200 ms en caliente y ocupa 55 MiB de PSS en reposo. Tauri tarda 650-670 ms y ocupa 195 MiB de PSS (374 de RSS). El principio de producto n.º 1 es «arranca al instante», y no se puede cumplir arrancando un motor web.
2. **Gasta cinco veces menos CPU al actualizarse** (3,7 % frente a 18 %) y pinta con una regularidad casi perfecta. La ventana de copia está abierta todo el rato que dura la copia, y gastar poco es parte de «transmitir eficiencia». Además, la CPU que no gasta la interfaz le queda al hash y a zstd.
3. **Quita el riesgo de WebKitGTK en Linux** que el plan ya señalaba: un solo renderizador y un solo proceso, el mismo comportamiento en los tres sistemas y una distribución sencilla en Linux.
4. **La licencia encaja** (opción GPLv3) y Slint ya trae bandeja del sistema, accesibilidad y arrastrar y soltar.

Lo que se pierde: la rapidez de diseño de CSS y React, y algunos plugins hechos (notificaciones, actualizador). Es un coste de desarrollo que se paga una vez. El de Tauri, en cambio, lo paga cada usuario en cada copia.

### Siguientes pasos si se adopta

- Recortar el arranque para tener margen bajo 200 ms: probar `renderer-skia` y `renderer-femtovg-wgpu` frente a FemtoVG y medir qué parte se lleva la creación del contexto EGL. Considerar mostrar la ventana antes de cargar nada más.
- Recortar las características de Slint (quitar `renderer-software` si no se usa) y medir el binario.
- Repetir `medir.py` en Windows y macOS en cuanto haya máquina o CI con GPU. Este spike solo midió Linux.
- Validar en los tres sistemas: soltar ficheros desde el explorador, notificaciones con `notify-rust` y la ventana con un lector de pantalla real (Narrator, VoiceOver y Orca).
- Incorporar al sistema de diseño de la Fase 3 la fuente con cifras tabulares fijadas (de Inter o Adwaita Sans, OFL).

## Limitaciones de la medición

- **La máquina no estaba en reposo**: a la vez, otro agente medía disco y compilaba. La carga media subió de 4 a 19 durante las tandas. Afecta sobre todo al arranque en frío de Slint (286 frente a 372 ms entre tandas) y a la compilación limpia. Las diferencias entre Slint y Tauri son mucho mayores que ese ruido.
- **«En frío» no es del todo en frío**: sin root no se puede vaciar toda la caché de páginas. Se expulsaron con `fadvise` los ficheros que mapean las apps, pero las páginas que tienen mapeadas otros procesos (libc, Mesa, GTK de otras apps abiertas) se quedan en memoria. Un arranque tras reiniciar el equipo será algo más lento en los dos casos, sobre todo en Tauri.
- **El primer fotograma no se mide igual en las dos**. En Slint es justo antes del `present`. En Tauri son dos `requestAnimationFrame` desde la página; incluye esperar a la fuente y una ida y vuelta IPC, pero no la composición entre procesos. Ninguna de las dos marcas captura cuándo el compositor muestra el fotograma, y en las dos faltaría ese mismo último paso.
- Solo se midió **Linux con Wayland y GPU AMD**. En Windows, Tauri usa WebView2 (Chromium), también multiproceso, y en macOS usa WKWebView. Las cifras allí serán otras, aunque el modelo de proceso web separado se mantiene.
- La CPU del compositor no se puede separar del todo de lo que hacen otras ventanas del escritorio. Se da como referencia: 3,5 % sin ninguna app.
- El **tema claro** no se comprobó visualmente: habría hecho falta cambiar la preferencia del escritorio. El código de los dos spikes lo soporta, con `prefers-color-scheme` en Tauri y `Palette.color-scheme` en Slint.
