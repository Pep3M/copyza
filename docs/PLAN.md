# Copyza: plan de construcción

## 1. Contexto

Copiador de ficheros gratuito y multiplataforma (Windows, macOS, cualquier Linux) en Rust, con un diseño que transmita eficiencia, mucha comodidad e información a la carta. Ver [README](../README.md), [PRODUCTO](PRODUCTO.md), [ARQUITECTURA](ARQUITECTURA.md) y la carpeta [investigacion](investigacion/).

Las duraciones suponen dedicación parcial (unas 10-15 h por semana). Cada fase acaba en algo usable y medido.

## 2. Objetivos medibles

- Fichero grande SSD→SSD: ≥ 95 % del límite del disco (igual que el mejor).
- 100 000 ficheros pequeños en NVMe: ≥ 1,5 veces más rápido que Robocopy `/MT` y FastCopy.
- 100 000 ficheros pequeños copiando datos en Linux: ≥ 1,5 veces el mejor copiador que copie datos en el mismo sistema de ficheros (en el Btrfs con compresión de desarrollo, ≥ 8 400/s frente a los 5 600 de rsync). El límite lo pone el sistema de ficheros: Btrfs no crea más de ~25 000 ficheros/s ni vacíos (ver [06-spike-io](investigacion/06-spike-io.md)). Siempre que se pueda, clonar.
- Muchos ficheros en HDD: ≥ 2 veces más rápido que TeraCopy.
- Copia + verificación: una sola lectura del origen y verificación real del destino, sin caché.
- Ficheros pequeños por red de casa con agente: ≥ 10 veces más rápido que copiar a una carpeta SMB.
- Arranque de la ventana < 200 ms; memoria en reposo < 60 MB.
- Cero pérdidas de datos: cada copia es reanudable y queda verificada o informada.

## 3. Fases

### Fase 0: cimientos (2 semanas)
- [x] Confirmar el nombre del proyecto y comprobar que está libre (crates.io, GitHub, dominio).
- [x] Elegir la licencia (ver Decisiones).
- [x] Crear el workspace de Cargo con los crates de ARQUITECTURA.md vacíos.
- [x] Configurar la CI en GitHub Actions: build y tests en Linux, macOS y Windows (x86_64 y arm64).
- [x] Configurar clippy, rustfmt, cargo-deny y un MSRV fijado.
- [x] Montar copyza-bench: corpus reproducible (grandes, 100 000 pequeños, mezcla real, vídeo, código) y script de comparativa.
- [ ] Medir la línea base en las máquinas propias: cp, rsync, xcp, fcp, Robocopy, FastCopy, TeraCopy, Explorador y Finder.
- [x] Hacer el spike de E/S: compio frente a backends propios. Medir y decidir.
- [x] Hacer el spike de GUI: la misma ventana de progreso en Tauri 2 y en Slint. Medir arranque, memoria y fluidez, y decidir.

### Fase 1: motor local correcto (4 semanas)
- [x] Escáner en flujo que emite trabajo antes de terminar de listar.
- [x] Planificador con estrategia por fichero: renombrar, clonar, copia en el kernel o flujo propio.
- [x] Clonado en los tres sistemas: FICLONE, clonefile y FSCTL_DUPLICATE_EXTENTS_TO_FILE.
- [x] Flujo propio con lectura única: hash BLAKE3 mientras se escribe.
- [x] Verificación del destino releyendo sin caché (O_DIRECT, F_NOCACHE, NO_BUFFERING).
- [x] Diario persistente que reanude tras matar el proceso o cortar la corriente.
- [x] Metadatos: fechas, permisos, atributos, xattrs, ACL, ADS, enlaces simbólicos y ficheros sparse.
- [x] Errores sin detener la copia: reintento, saltar e informe final con causa.
- [x] Conflictos: saltar idénticos por hash y reglas reemplazar, conservar ambos o más nuevo.
- [x] Comprobaciones previas: espacio libre, límite de 4 GB en FAT32 y nombres o rutas inválidos en el destino.
- [x] CLI copyza cp, mv y verify con salida humana y JSON.
- [x] Tests de integridad con fuzzing de rutas raras, cortes simulados y discos llenos.

### Fase 2: rendimiento local (4 semanas)
- [x] Detectar el disco físico de cada volumen (LVM, LUKS, RAID, particiones) y si es HDD, SSD, NVMe o USB.
- [x] Cola automática por disco físico: encadenar en el mismo disco y paralelizar entre discos distintos.
- [x] Camino rápido por fichero: caché de carpetas abiertas y metadatos por descriptor (io_uring medido y descartado, menos del 5 % de mejora).
- [x] Quitar las comprobaciones statx repetidas: de 17,9 a 13,9 llamadas por fichero y de 9 000 a 12 900 ficheros pequeños/s.
- [x] Renombrar por descriptor de carpeta (renameat2) y tamaño del temporal desde el backend: de 13,9 a 11,9 llamadas por fichero; 12 300 ficheros pequeños/s (el techo es Btrfs, no las llamadas).
- [x] Mostrar en la CLI «En cola» cuando otra copia usa el mismo disco.
- [x] Orden físico de lectura en HDD (FIEMAP, F_LOG2PHYS_EXT y FSCTL_GET_RETRIEVAL_POINTERS), sin coste en NVMe.
- [ ] Medir el orden físico en un HDD real del usuario (meta: 1,5 veces más rápido en ficheros pequeños).
- [x] Reserva previa del tamaño y fsync agrupados con el diario como garantía.
- [x] Tamaño de bloque y buffers adaptativos, con detección de la caída de velocidad de los USB (caché SLC).
- [x] Repartir el hash BLAKE3 de un fichero grande entre hilos (copia y verificación): `grandes` hacia tmpfs de 3,5 a 2,5 s, del 47 % al 57 % de dd.
- [x] Sin reserva previa en tmpfs (fallocate ponía a cero cada página antes de escribirla): `grandes` hacia tmpfs de 3,6 a 3,3 s con verificación y de 2,9 a 2,5 s sin ella.
- [ ] Llegar al 90 % de dd hacia tmpfs en `grandes` (hoy el 53 % con verificación y el 67-70 % sin ella): aquí no se puede, porque escribir 4,3 GB en tmpfs ya cuesta ~2,1 s y no escala con hilos; falta medirlo en una máquina con memoria holgada y solapar el hash de la copia con la escritura (la relectura solapada se probó y no gana).
- [x] No calcular el hash al copiar cuando la verificación está desactivada.
- [x] Emitir el aviso de sincronización lenta una sola vez por tarea.
- [x] Modo discreto con prioridad de E/S y CPU baja (Linux, macOS y Windows) y freno cuando otro programa usa el disco.
- [x] Modo discreto que frena también sincronizaciones y metadatos: freno cada 200 ms, coste por fichero, como mucho 64 MiB sin sincronizar y vaciado por tramos de 8 MiB (el lector conserva el 45-90 %, mediana ~61 %, antes 28-83 %).
- [ ] Modo discreto: que otro programa conserve el 70 % de su velocidad de lectura. En este QLC no se puede medir: con la copia parada del todo el lector sigue al 55-69 % por lo que el disco vuelca de su caché SLC; falta medirlo en un disco no QLC o en un HDD (caso 5) y decidir si --discreto arranca ya frenado en discos QLC o USB.
- [x] Opción de la CLI para limitar la velocidad de copia (--limite).
- [x] Estrategia y sincronización elegibles a mano (--estrategia, --sincronizacion) y medida de CPU en las comparativas.
- [x] Comparativas contra la línea base de la Fase 0 publicadas en docs/benchmarks.md.
- [x] Flujo de comparativas en la CI (Linux, macOS y Windows) y protocolo para medir en las máquinas del usuario (docs/benchmarks/protocolo.md).
- [ ] Medir en la máquina Windows del usuario: 100 000 pequeños ≥ 1,5 veces Robocopy /MT y FastCopy, y su línea base (protocolo, casos 4 y 6).
- [ ] Medir en el Mac del usuario la línea base con cp, rsync, ditto y Finder (protocolo, caso 6).
- [ ] Medir entre dos discos del usuario: fichero grande ≥ 95 % del límite del disco (protocolo, caso 1).
- [ ] Medir en un HDD del usuario: muchos ficheros ≥ 2 veces TeraCopy o rsync, y dos copias a la vez (protocolo, caso 2).
- [ ] Probar el aviso de caída de velocidad en una memoria USB real (protocolo, caso 3).
- [x] Arreglar la copia en HFS+ (macOS): SEEK_DATA da ENOTTY y el límite de nombre es en UTF-16 (test con imagen hdiutil; ninguna copia falla en la CI de comparativas).
- [x] Averiguar por qué la verificación normal cuesta un 55 % en pequenos aunque todo se clone (12,1 s frente a 7,7 s sin verificar): era un artefacto de la tanda (copyza medía siempre primero, justo tras escrituras masivas, con el QLC ocupado); copyza-bench ahora intercala las herramientas y espera a que el disco se calme, y las dos variantes empatan.
- [x] Windows con ficheros pequeños: copyza-bench vacía la caché de escritura del volumen tras cada copia y la sincronización agrupada vacía el volumen una vez por grupo (administrador) o cada fichero de uno en uno (sin él); en la CI, de 130-160 a 1 350-1 860 ficheros/s en pequenos (de 12-19 a 1,1-1,9 veces más lento que Robocopy).
- [ ] Windows sin administrador (270-830 ficheros/s en la CI, un FlushFileBuffers por fichero) y con él (0,47 veces Robocopy /MT:16): acercarse a Robocopy /MT en metadatos, creación y renombrado.
- [x] macOS: abaratar la relectura sin caché de los ficheros pequeños (sin el F_FULLFSYNC por fichero, el flujo verificado va a 0,9-1,4× del flujo sin verificar en la CI, antes 3-20×).

### Fase 3: interfaz y comodidad (5 semanas)
- [x] Sistema de diseño: tipografía, números tabulares, color de acento, claro y oscuro, y movimiento informativo.
- [x] Ventana de copia con los niveles de información 0 a 3 desplegables.
- [x] Indicador de qué limita la copia y de la estrategia elegida, explicada en una frase (motor, CLI con `copyza cp --detalle` y nivel 2 de la ventana, [fase3](diseno/fase3.md) §7.B).
- [ ] Tiempo restante estabilizado y honesto. Estimador del motor, CLI y ventana (con su redondeo) hechos y probados con trazas sintéticas; con los contadores de trabajo de verdad hecho, como se lee, da un 0-17 % de error medio en `codigo`, `grandes`, `pequenos` y dos `mezcla` (con el 80-100 % dentro del ±30 %; lo que falta es el primer segundo en «calculando…»), pero no en las copias cuya velocidad cambia a mitad (`video` con la caché SLC agotada, `mezcla-3`: error medio del 31 al 60 %); decidido no bajar el criterio y volver a «calculando…» cuando el modelo pasa a más del doble, ver [fase3](diseno/fase3.md) §7.B.
- [x] Panel de conflictos y errores no modal, con decisiones recordadas.
- [x] Vista previa antes de copiar (qué se copia, qué se salta y si cabe).
- [ ] Bandeja del sistema, arrastrar y soltar, y atajos de teclado. Hechos y probados sin pantalla (atajos, bandeja con el escritorio falso) y en la prueba de humo con una bandeja falsa; falta la prueba a mano: bandeja real y soltar desde el explorador en Windows, macOS y X11 ([protocolo](benchmarks/protocolo.md), caso 7: P2, P7 y P8).
- [ ] Al terminar: notificación, expulsar el USB, suspender o apagar, e impedir la suspensión durante la copia. Hechos y probados con el escritorio falso (orden fin → cuenta atrás → acción); falta la prueba a mano con una memoria USB y la máquina de verdad en los tres sistemas ([protocolo](benchmarks/protocolo.md), caso 7: P3 a P6).
- [x] Historial con búsqueda e informe exportable.
- [x] Destinos favoritos y perfiles de copia.
- [x] Idiomas español e inglés y revisión de accesibilidad (teclado, lector de pantalla y contraste). Inglés empaquetado y con cobertura completa, idioma del sistema, región viva, contraste AA, foco y «reducir movimiento» del sistema; selector de idioma en los ajustes; queda la pasada manual con Orca, Narrador y VoiceOver ([fase3](diseno/fase3.md) §7.K).
- [x] Medir la interfaz en Linux (arranque, memoria, CPU, fluidez, respuesta y GUI frente a CLI) y protocolo a mano para Windows y macOS ([benchmarks](benchmarks.md#interfaz-fase-3), [protocolo](benchmarks/protocolo.md) caso 7). Cumplen arranque (56-64 ms), memoria en reposo (28 MiB) y con una copia (64 MiB), CPU oculta y en reposo, respuesta y `pequenos` al 98,7 % de la CLI.
- [ ] Metas de la interfaz que no se cumplen en Linux (2026-12-25): un fotograma por entrega (de 2,3 a 1,27 con la gráfica); CPU copiando 2,39-2,49 % en «Simple» (meta 2 %, la limita el maquetado de texto de parley), 3,68-3,78 % con gráfica (✓) y 3,98-4,08 % con gráfica y cola (en el límite); 100 copias +3,2-4,0 MiB cerrando las tarjetas (✓); `grandes` GUI/CLI 101 % (✓); 10 tareas: el motor bajó de 233 a 61 MB en la Fase 6 (falta medirlo con la ventana, protocolo O4), latencia p99 de 32-36 ms y binario de 29,1 MiB (25,6 con el perfil `distribucion`; fijo de ICU, zbus y Slint). Ver [benchmarks](benchmarks.md).
- [ ] Medir la interfaz en Windows y macOS y pasar las pruebas a mano ([protocolo](benchmarks/protocolo.md), caso 7).

- [x] Bocetos del rediseño de la interfaz aprobados: pestañas Copias, Registro y Ajustes; columna de copias con detalle; cola ordenable; gráfica con ejes y cuello de botella ([fase3-rediseno](diseno/fase3-rediseno.md), [bocetos](https://claude.ai/artifact/Mb8KrSJnby1KzGBeNKajcY)).
- [x] Rediseño R1: cola viva del motor (orden por peso, grupo de pequeños en paralelo, mover, quitar y meter en el grupo con la copia en marcha, progreso del fichero en curso, capacidad del origen y del destino).
- [x] Rediseño R2: registro completo (decisiones, eventos, gráfica de toda la copia, tramos y reparto del cuello, retención por días).
- [x] Rediseño R3: ventana nueva con pestañas, columna de copias, detalle y gráfica con ejes.
- [x] Rediseño R4: cola en la ventana con arrastrar y soltar, marcar varios, grupo de pequeños plegable y deshacer.
- [x] Rediseño R5: pestaña Registro.
- [x] Rediseño R6: turnos entre copias con prioridad y «Empezar ya».
- [x] Rediseño R7: pestaña Ajustes con las opciones reales, aplicadas en caliente.
- [x] Rediseño R8: humo, medidas sin empeorar y protocolo a mano al día.

### Fase 4: integración con el sistema (3 semanas)
- [ ] Windows: menú contextual y sustitución opcional de la copia del Explorador (Ctrl+C / Ctrl+V). Hechos (verbos en HKCU sin DLL y pegado opcional con gancho de teclado fuera del Explorador), probados en la CI el registro y el portapapeles; falta la prueba a mano del Ctrl+V ([protocolo](benchmarks/protocolo.md), caso 8: I3) y el primer nivel del menú de Windows 11, que exige MSIX (Fase 7).
- [ ] macOS: Finder Sync Extension o Servicios con «Copiar con Copyza». Servicios de Automator hechos y ejecutados en la CI; falta verlos en el menú de Finder (caso 8: I1).
- [x] Linux: acciones para Nautilus, Dolphin, Thunar y Nemo, y apertura desde el portal de ficheros.
- [ ] Registrar Copyza como manejador de arrastrar y soltar a su icono en cada sistema. Hecho en Linux y Windows; en macOS, Copyza.app con openURLs hecho en la Fase 7 y probado en la CI (soltar=success); falta la prueba a mano en el Dock.
- [x] Probar desinstalación limpia, sin dejar el Explorador roto si se quita.

### Fase 5: red entre equipos de casa (6 semanas)
- [x] Agente copyza agent por stdio y destinos SSH (como rsync).
- [x] Protocolo: saludo, manifiesto, lo que ya tiene el destino, paquetes y confirmaciones.
- [x] Empaquetado de ficheros pequeños en flujo continuo y troceado de los grandes.
- [x] Compresión zstd con salto por tipo de fichero y muestra de compresibilidad.
- [x] Deduplicación: no enviar lo que el destino ya tiene por hash.
- [x] Delta por chunking según el contenido para ficheros modificados.
- [x] Reanudación por trozo tras cortes de wifi.
- [x] Transporte QUIC nativo con varios flujos.
- [x] Descubrimiento mDNS y emparejamiento con código y clave fijada.
- [x] Interfaz: los equipos emparejados aparecen como destinos.

### Fase 6: optimizador adaptativo (4 semanas)
- [x] Métricas por etapa cada 250 ms con ocupación de los buffers entre etapas.
- [x] Detección del cuello de botella y su exposición a la interfaz.
- [x] Perfiles iniciales por tipo de hardware para copias cortas.
- [x] Bucle de control con histéresis para hilos, bloque, nivel de zstd, tamaño de paquete y flujos.
- [x] Diccionarios zstd entrenados por lote para ficheros pequeños parecidos: medido y descartado (con paquetes de 4 MiB empeoran la compresión un 0,4-1,1 %); la capacidad queda reservada en el protocolo ([fase6](diseno/fase6.md) §11).
- [x] Ajuste por batería y energía.
- [x] Registro de decisiones con su motivo (nivel 3) y exportación JSON.
- [x] Validar con la comparativa que cada palanca mejora o se desactiva sola. Probado con plantas y discos simulados; en el SSD de desarrollo los perfiles ya aciertan y cada prueba se deshace sola; la ganancia en HDD, USB o NAS queda para la prueba a mano ([protocolo](benchmarks/protocolo.md), O1).
- [x] Probar el temporal sin nombre (O_TMPFILE y linkat) para pasar de unos 12 000 a 20 000 ficheros pequeños/s en Btrfs: probado y descartado; con los datos sincronizados antes de dar nombre (la garantía del motor) va de un 6 % mejor a un 15 % peor en Btrfs; queda la medida en `copyza-bench perfil` para ext4 y XFS (protocolo, O3).

### Fase 7: distribución y lanzamiento (3 semanas)
- [ ] Windows: instalador MSI o MSIX, versión portable, winget y Scoop, y firma de código. MSI por usuario, zip portable y plantillas de winget y Scoop hechos y probados en release.yml; falta la firma (secretos de Azure Trusted Signing o SignPath) y MSIX.
- [ ] macOS: DMG universal firmado y notarizado, y Homebrew cask. Copyza.app universal, DMG y cask hechos; falta la firma y la notarización (cuenta de Apple).
- [x] Linux: AppImage, Flatpak (Flathub), .deb, .rpm y AUR. Paquetes hechos y probados en release.yml; el envío a Flathub y AUR queda para la publicación.
- [x] Actualizaciones automáticas opcionales y firmadas (desactivadas por defecto, minisign; falta generar el par de claves, ver [fase7](diseno/fase7.md) §5.2).
- [x] Web del proyecto con comparativas reales y documentación de la CLI (`web/`; se despliega al activar Pages y la variable `COPYZA_PAGES`).
- [ ] Beta pública con un canal para informar de fallos. 0.9.0-beta.2 de prueba en un Windows 11 real: ventana que cabe a cualquier escala, icono y VERSIONINFO, instalador con interfaz; falta la prueba del usuario y la etiqueta.
- [ ] Versión 1.0.

### Fase 8: integridad avanzada y extras (continuo)
- [x] Manifiestos .blake3 y .sha256 y «verificar carpeta contra manifiesto».
- [x] Registros de recuperación opcionales (estilo PAR2).
- [x] Modo disco dañado para rescatar lo legible con bloques decrecientes.
- [x] Modo espejo o sincronización con vista previa obligatoria de borrados.
- [x] Copias programadas.
- [x] Server-side copy en NAS cuando el sistema no lo use.
- [ ] NVMe copy offload cuando esté en el kernel. A diciembre de 2026 no está en el núcleo (REQ_OP_COPY sigue en revisión); llegará por `copy_file_range`, que el motor ya usa ([fase8](diseno/fase8.md) §9).
- [x] Destinos en la nube (S3, R2…).

## 4. Riesgos

- **Pérdida de datos por un bug**: es el riesgo que mata el proyecto. Mitigación: diario, escribir en un fichero temporal y renombrar al final, tests de cortes y fuzzing, y beta larga.
- **Sustituir la copia del Explorador** es delicado y puede romper el Explorador. Mitigación: opcional, desactivable y reversible al desinstalar.
- **Firma de código**: Apple exige una cuenta de desarrollador (99 USD al año) para notarizar. En Windows, sin firma, SmartScreen asusta al usuario. Opciones: SignPath Foundation (gratis para código abierto) o Azure Trusted Signing.
- **Slint** (elegido): la bandeja del sistema, las notificaciones y el arrastrar y soltar a la ventana necesitan crates aparte (`tray-icon`, `notify-rust`…) y hay que probarlos en los tres sistemas en la Fase 3. El arranque está justo en el límite de 200 ms.
- **Antivirus en Windows**: limita los ficheros pequeños y no se puede evitar. Mitigación: detectarlo, decirlo al usuario en el nivel 2 y documentar exclusiones.
- **Alcance**: hay muchas funciones. Mitigación: cada fase entrega algo usable, y la red y el optimizador van después de un copiador local excelente.

## 5. Decisiones

**Tomadas (2026-12-19):**
- Lenguaje Rust: rendimiento nativo, binario único y multiplataforma.
- Gratuito y multiplataforma: Windows, macOS y cualquier distro Linux.
- Hash BLAKE3 por defecto: rápido y paralelizable; SHA-256 para manifiestos compatibles.
- Compresión zstd: adaptativa y con diccionarios.
- Primero local, después red: el copiador local tiene que ser excelente antes de la red.
- Nombre «Copyza» (2026-12-19): libre en crates.io, GitHub, npm, AUR y los dominios .app, .dev, .io, .org y .net. «Calco» estaba ocupado en crates.io, en GitHub y en .app, .dev e .io. copyza.com está aparcado en Sedo.
- Licencia GPL-3.0-or-later (2026-12-19): que nadie pueda cerrarlo.
- Repositorio público desde el día 1 (2026-12-19): CI gratis en las tres plataformas.
- Motor de E/S sobre un pool de hilos con llamadas bloqueantes (2026-12-19, spike en [06-spike-io](investigacion/06-spike-io.md)), detrás de un trait de backend síncrono y por lotes. compio no ganó en ninguna medida, obliga a escribir el motor en async y sigue en versiones 0.x. io_uring o IoRing entran en la Fase 2 solo si ganan en ext4, XFS o NTFS.
- Fase 1 cerrada (2026-12-20): las pruebas de integridad (unas 600 muertes con kill -9, cortes en cada punto, EIO y ENOSPC, rutas raras) encontraron una pérdida de datos con enlaces simbólicos en el destino, ya corregida con defensas en profundidad (ver §6.3 de [diseno/fase1](diseno/fase1.md)). Sin probar: clonado en ReFS (la CI no tiene volúmenes ReFS).
- Diario con redb (2026-12-19): escrito solo en Rust, transaccional y sin dependencias de C, así que compila igual en los tres sistemas.
- Interfaz con Slint (2026-12-19, spike en [05-spike-interfaz](investigacion/05-spike-interfaz.md)): arranque de ~180-200 ms frente a ~650 ms con Tauri, 55 MiB de PSS en reposo frente a 195, y cinco veces menos CPU al actualizar. Es la única que cumple los objetivos del §2 y evita el riesgo de WebKitGTK. A cambio se pierde la rapidez de CSS y las cifras tabulares exigen una fuente propia.

- Fase 3 (2026-12-21, diseño en [diseno/fase3](diseno/fase3.md)): la GUI corre en su propio proceso, sin servicio aparte, con una sola ventana de tarjetas y la lógica en un crate sin Slint (copyza-vista). El MSRV sube a 1.95 porque Slint 1.19 lo exige. deny.toml admite `GPL-3.0-only` (solo para Slint, que se usa bajo su opción GPLv3) y `Unlicense` (ksni): el código de Copyza sigue siendo GPL-3.0-or-later y el binario de la GUI se distribuye, en la práctica, como GPL-3.0. Renderizador por software por defecto (2026-12-21, paquete A, medido en este portátil con Wayland a 1080p): primer fotograma en 31 ms frente a 79 ms de FemtoVG y 82 de Skia, 18 MiB de PSS en reposo frente a 39-40, y la mitad de CPU en el hilo de la interfaz durante una copia (5-6 % frente a 11-12 %, también a escala 2). Skia no cabe en los 20 MiB (29 MB). FemtoVG queda compilado (`COPYZA_RENDERIZADOR=femtovg`, que vuelve al de software si no hay OpenGL).

**Pendientes:**
- Telemetría: ninguna u opcional y anónima.

**Abiertas:**
1. ¿Aceptar donaciones (GitHub Sponsors) para cubrir la firma de código?
