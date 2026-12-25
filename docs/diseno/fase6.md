# Fase 6: optimizador adaptativo

Que cada copia vaya al ritmo que le conviene a su hardware sin que nadie toque nada: valores iniciales por tipo de disco, medidas cada 250 ms, un bucle de control que prueba una palanca cada vez y se queda con lo que mejora, y menos gasto con batería. **El optimizador nunca cambia qué se copia ni cómo se garantiza**: solo cuántos hilos trabajan a la vez, de cuánto en cuánto se lee y se escribe, cuánto se comprime, el tamaño de los paquetes y por cuántos flujos van. El diario, la reanudación, la verificación, el no sobrescribir y el orden de las sincronizaciones son los mismos con cualquier valor.

Código: `crates/copyza-opt` (puro, sin E/S salvo leer la energía), `crates/copyza-core/src/optimizador.rs` (el motor), `crates/copyza-net/src/ajuste.rs` (el emisor de red) y el presupuesto de búferes en `crates/copyza-io/src/buffer.rs`. Pruebas: las de cada módulo de copyza-opt (plantas simuladas), `crates/copyza-core/tests/optimizador.rs` (el motor con un disco simulado que se atasca), `crates/copyza-net/src/ajuste.rs` y `crates/copyza-net/tests/quic.rs`.

## 1. Decisiones de conjunto

- **Un crate nuevo, copyza-opt, con dependencias copyza-core → copyza-opt → copyza-io** (y copyza-net → copyza-opt). Todo lo que decide es puro: recibe el instante y los contadores y devuelve cambios. Así se prueba con plantas simuladas (un «disco» cuya velocidad depende de los hilos) sin copiar nada, y el mismo bucle sirve para el motor y para la red.
- **Una palanca cada vez**, con medida antes y después. Mover dos a la vez no deja saber cuál ayudó. Con copias de pocos segundos no da tiempo a probar nada: se quedan con el perfil, que es lo que pedía la fase («perfiles iniciales para copias cortas»).
- **Lo que no mejora se desactiva solo, medido.** Una prueba se acepta solo si la mejora pasa del 5 % **y** de dos veces el error típico combinado de las dos medidas (el ruido de un SSD QLC llega al 20 %). Tras dos pruebas fallidas seguidas, la palanca queda **desactivada** (si nunca mejoró) o **asentada** en su mejor valor (si mejoró alguna vez); una asentada se vuelve a explorar si cambia lo que limita la copia.
- **Nada de esto se ve en la ventana más que en el nivel 3** (detalle técnico): las decisiones van como evento `ajuste` y se guardan en el registro de la copia. La ventana no cambia de aspecto; el «qué limita la copia» que ya enseñaba sale ahora de copyza-opt.

## 2. Métricas por etapa (cada 250 ms)

`copyza_opt::metricas`: cada `PERIODO` (250 ms) el motor toma una `MuestraEtapas` con el rendimiento del tramo (bytes/s y ficheros/s) y el llenado de los buffers entre etapas:

| Buffer | Entre | Capacidad |
|---|---|---|
| `planificacion` | escáner → planificador | 65 536 |
| `sincronizacion` | ejecutores → sincronizador (solo agrupada) | 2 × ejecutores |
| `verificacion` | ejecutores o sincronizador → verificadores | 2 × 4096 (agrupada) o 2 × verificadores |
| `diario` | verificadores → diario | 8192 |

Va en el evento `progreso` como `motor.buffers` (porcentajes enteros y la etapa que es cuello por los buffers, si la hay). La etapa cuello por buffers es la más aguas abajo con la entrada llena (≥ 80 %) y la salida no llena: es la que no da abasto.

El rendimiento que optimiza el bucle es **trabajo/s = bytes/s + ficheros/s × 256 KiB**: con ficheros grandes manda el caudal y con pequeños el número de ficheros, sin cambiar de métrica a mitad. Los ficheros se cuentan con un contador nuevo, `ficheros_terminados`, que sube al acabar cada fichero en el ejecutor: los que ya había (`ficheros_hechos`, por lote y por grupo de sincronización) suben a saltos de miles y daban medidas con un ruido del 25-99 % que hacía rechazar mejoras reales.

## 3. Cuello de botella

La heurística de la Fase 3 (`limitante.rs` del motor: reparto del tiempo de los ejecutores por etapa, con histéresis de 3 s) se mudó entera a `copyza_opt::cuello` y el motor la reexporta: la ventana y la CLI la usan como siempre, sin cambiar su aspecto. Lo nuevo es el llenado de la cola de verificación: con ella llena (≥ 90 %) la verificación es el cuello aunque los verificadores no estén ocupados el 70 % del tiempo (pasaba con la sincronización agrupada, que suelta grupos de miles de ficheros de golpe).

El cuello decide qué palancas se prueban (`relevantes`): con disco de origen o de destino, hilos y bloque; con muchos ficheros pequeños o CPU, solo hilos; con el límite de velocidad, el modo discreto, la cola de discos o el escaneo, nada (las medidas no dicen nada de las palancas y se descartan).

## 4. Perfiles iniciales por hardware

`copyza_opt::perfil`, los valores que ya usaba el motor (diseño de la Fase 2, §3.6), ahora en un solo sitio:

| Clase | Hilos | Bloque |
|---|---:|---:|
| NVMe | 8 | 1 MiB |
| SSD SATA | 4 | 1 MiB |
| HDD | 1 (2 si se lee en orden físico) | 4 MiB |
| USB | 2 | 4 MiB |
| Red (montada) | 4 | 8 MiB |
| tmpfs y desconocido | 8 | 1 MiB |
| Red de Copyza (QUIC/SSH) | zstd 3, paquete 4 MiB, 4 flujos | — |

Con varias copias a la vez en el mismo proceso (la ventana), los hilos de cada una se reparten: `hilos_con_tareas` = mín(perfil, ⌈16 / copias⌉). Con diez copias, 2 hilos cada una en vez de 8 (de 224 hilos a 145 en total). Queda anotado como decisión con motivo `presupuesto`.

## 5. Bucle de control con histéresis

`copyza_opt::control::Controlador`, una máquina de estados por copia:

1. **Arranque** (2 s): nada; una copia más corta acaba con el perfil.
2. **Base**: espera 750 ms a que se asiente lo último que cambió (colas, permisos, caché) y mide 2 s.
3. **Prueba**: mueve la palanca que toca (por turno entre las relevantes y activas) un paso (×2 o ÷2, o ± n), espera 750 ms y mide 2 s.
4. **Decide**: si la ganancia pasa del umbral (5 % y dos errores típicos), se queda (`mejora`) y la siguiente prueba sigue en la misma dirección; si no, vuelve al valor anterior (`sin_mejora`) y la próxima vez prueba la otra dirección. Dos fallos seguidos: `desactivada` o asentada.
5. **Corte**: una prueba que va claramente peor (con 4 muestras, más de un 20 % por debajo de la base y fuera del ruido) se juzga sin esperar al final de su ventana. Una prueba fallida cuesta lo que dura, y las caras son las que hunden la velocidad: en el portátil de desarrollo, la mitad de hilos en el SSD daba −25 a −62 % durante 2,75 s; con el corte, 1,75 s como mucho.

Las palancas y sus rangos:

| Palanca | Dónde | Rango | Paso | Primero |
|---|---|---|---|---|
| Hilos (ejecutores a la vez) | motor | 1 – los lanzados | ×2 | bajar |
| Bloque | motor | 256 KiB – 16 MiB (y hilos × bloque × 2 ≤ 64 MiB) | ×2 | subir |
| Nivel de zstd | emisor de red | 1 – 9 | ±2 | subir |
| Tamaño de paquete | emisor de red | 512 KiB – 4 MiB | ×2 | bajar |
| Flujos activos | emisor de red (QUIC) | 1 – los abiertos | ±1 | bajar |

Los hilos se aplican con un tope en los permisos de cada disco (`DiscoEnCola`): no se paran ni se lanzan hilos, solo cuántos lotes van a la vez. El bloque, con el tamaño del pool de cada grupo de ejecutores (`BackendEnCola`), que ya cambiaba entre lotes. Ninguno toca qué se copia.

`--sin-optimizar` (CLI, `Opciones::optimizar = false`) deja el perfil toda la copia y solo anota de dónde parte (para comparar). `--simular` tampoco optimiza.

## 6. En el motor

`copyza-core/src/optimizador.rs`: el coordinador lo llama en cada vuelta (5 ms) y actúa cada 250 ms (detalle en la cabecera del módulo). El controlador se crea cuando existe el primer grupo de ejecutores (antes no se sabe la clase del disco). Las decisiones salen como `CuerpoEvento::Ajuste` (nivel 3) y el recolector del registro (R2) las guarda en `RegistroCopia::ajustes`.

## 7. Batería y energía

`copyza_opt::energia`: `FuenteSistema` lee, como mucho cada 15 s,

- **Linux**: `/sys/class/power_supply` (batería del sistema, sin las de ratones y teclados con `scope=Device`; cargador `Mains`/`USB` conectado) y `/sys/firmware/acpi/platform_profile` (`low-power` = ahorro).
- **Windows**: `GetSystemPowerStatus` (línea de corriente, porcentaje y ahorro de batería).
- **macOS**: `pmset -g batt` y `pmset -g` (`lowpowermode 1`).

Con batería (o modo ahorro) el bucle **deja de probar** (cada prueba gasta), deshace la prueba en curso y baja las palancas con tope: hilos a la mitad del perfil (1 por debajo del 20 %) y zstd a nivel 3 como mucho. Al volver la corriente, cada palanca vuelve a su valor de antes y se vuelve a medir. Las pruebas usan fuentes falsas (`FuenteFalsa`, un sysfs en una carpeta temporal y, en el motor, `COPYZA_ENERGIA_FALSA` con la feature `pruebas`); nada lee la batería real del equipo que ejecuta los tests.

## 8. Registro de decisiones y JSON

`copyza_opt::decision`: cada decisión lleva el instante (ms desde el inicio), la palanca, el valor de antes y el nuevo, el rendimiento medido y el **motivo**: `perfil`, `prueba` (con el cuello), `mejora` y `sin_mejora` (con la ganancia), `desactivada` (con las pruebas hechas), `bateria` (con el porcentaje), `corriente`, `presupuesto` (con las copias a la vez) y `no_compensa`. Como mucho 1000 por copia (las demás se cuentan en `omitidas`).

Salen en el evento `ajuste` (`copyza cp --json`), en el registro de la copia (historial) y con `copyza cp --decisiones FICHERO` en un JSON:

```json
{
  "decisiones": [
    { "t_ms": 0, "palanca": "hilos", "de": null, "a": 8, "motivo": { "tipo": "perfil" }, "rendimiento": null },
    { "t_ms": 4561, "palanca": "hilos", "de": 8, "a": 4, "motivo": { "tipo": "prueba", "cuello": "por_fichero" }, "rendimiento": 41230000.0 },
    { "t_ms": 7348, "palanca": "hilos", "de": 4, "a": 8, "motivo": { "tipo": "sin_mejora", "ganancia": -0.18 }, "rendimiento": 33500000.0 }
  ]
}
```

En la red, las del emisor van en `Informe::ajustes` y en el mismo `--decisiones` cuando el que envía es este equipo.

## 9. En la red

`copyza-net/src/ajuste.rs`, un hilo `red-ajuste` por transferencia que envía:

- **Medida**: los bytes originales que **ya salieron por el transporte** (los cuenta el escritor de cada flujo), no los producidos: las colas de salida guardan hasta 64 tramas por flujo y absorberían cualquier cambio durante segundos.
- **Cuello**: el llenado de la cola de los compresores y el de las colas de los escritores. Llena la de los escritores, manda la red (se prueban nivel, flujos y paquete); llena la de los compresores, manda la CPU (solo el nivel); ninguna llena, manda leer los orígenes o el receptor y no se prueba nada.
- **Compatibilidad**: el paquete nunca pasa de los 4 MiB que espera un receptor antiguo, los trozos de un fichero grande siguen en su flujo de siempre (el receptor los necesita en orden) y el nivel de zstd no viaja (cada paquete se descomprime igual). Nada del protocolo cambia, así que funciona con agentes de antes.
- El agente que envía (`copyza cp equipo:ruta local`) también ajusta lo suyo; `--sin-optimizar` no viaja por el protocolo.

## 10. Presupuesto común de búferes

Medido con `copyza-bench memoria` (nuevo: lanza N copias frenadas en un proceso, como la fase «diez» de `medir.py` pero sin ventana, y lee `/proc/self`): con diez copias, **233 MB** de RSS ya con el reparto de hilos (§4). El mapa de memoria daba diez regiones de 17 MiB que no eran búferes de datos: **los canales acotados del motor reservan sus huecos al crearse** (crossbeam), y con los mensajes en línea (144, 352 y 528 bytes) el de entrada (65 536 huecos), el de verificación (8192) y el del diario (8192) sumaban 17 MiB por copia, aunque estuvieran vacíos. Ahora los mensajes van en `Box` (8 bytes por hueco): **de 233 a 71 MB** sin tocar nada más.

Lo demás eran búferes de lectura y escritura (1-8 MiB por hilo). `copyza-io` lleva ahora la cuenta de los búferes vivos del proceso y un **presupuesto común de 32 MiB** (`PRESUPUESTO_BUFFERS`), blando: pasado el tope, un búfer nuevo sale a la mitad, la cuarta parte… (hasta 256 KiB, sin perder la alineación de la E/S sin caché) y un pool no se queda los que le devuelven. Nadie espera por el presupuesto: un hilo que espera un búfer teniendo otro (el lector adelantado) podría interbloquearse. Una copia sola no lo nota (8 ejecutores con 1 MiB, o 2 de 4 MiB más la relectura sin caché de 8 MiB, caben).

| Diez copias en un proceso (`copyza-bench memoria`) | RSS | PSS | Hilos | Búferes |
|---|---:|---:|---:|---:|
| Antes (con el reparto de hilos ya puesto) | 233 MB | 230 MB | 145 | — |
| Mensajes de los canales en `Box` | 71-98 MB | 68-95 MB | 145 | 43-48 MiB |
| Y presupuesto de 32 MiB | **61-64 MB** | **59-61 MB** | 145 | 32-35 MiB |

(La horquilla es a los 3, 10 y 16 s de empezar.) La ventana en reposo ocupa 23 MiB, y la meta del §2 de la Fase 3 es < 80 MB con diez copias; la medida con la ventana de verdad (`crates/copyza-app/humo/local.sh medir`, fase «diez») queda para quien tenga que compilar la ventana en modo release (ver §15).

## 11. Diccionarios de zstd: medido y descartado

La idea era entrenar un diccionario con los primeros ficheros pequeños de un lote y comprimir con él los siguientes (capacidad `DICCIONARIOS`, ya reservada en el protocolo). Medido con el `zstd` del sistema sobre el corpus (diccionario de 110 KiB entrenado con 3000 ficheros y aplicado a los 6000 siguientes, nivel 3):

| Conjunto | Paquete | Sin diccionario | Con diccionario | Diferencia |
|---|---:|---:|---:|---:|
| `codigo` | 64 KiB | 1 233 278 | 1 137 251 | −7,8 % |
| `codigo` | 256 KiB | 1 171 784 | 1 138 939 | −2,8 % |
| `codigo` | 1 MiB | 1 132 156 | 1 140 700 | +0,8 % |
| `codigo` | **4 MiB (el de Copyza)** | 1 124 184 | 1 136 015 | **+1,1 %** |
| `pequenos` | 64 KiB | 2 830 045 | 2 705 263 | −4,4 % |
| `pequenos` | 256 KiB | 2 746 858 | 2 715 930 | −1,1 % |
| `pequenos` | 1 MiB | 2 722 154 | 2 725 670 | +0,1 % |
| `pequenos` | **4 MiB** | 2 715 078 | 2 725 010 | **+0,4 %** |

(Bytes de los 4 MiB primeros de los ficheros de prueba, comprimidos en paquetes del tamaño indicado.) Un diccionario solo ayuda cuando cada trozo comprimido es pequeño y no tiene de dónde aprender. Copyza ya comprime los ficheros pequeños **juntos en paquetes de 4 MiB**, y ahí zstd aprende de los primeros ficheros del paquete lo mismo que traería el diccionario: con 4 MiB el diccionario **empeora** un 0,4-1,1 %. Paquetes más pequeños con diccionario quedan igual o peor que los de 4 MiB sin él. Así que la palanca queda **desactivada por medida** (`no_compensa`) y no se añade al protocolo: un mensaje nuevo, su capacidad, el entrenamiento por lote y su compatibilidad con agentes antiguos, para nada. La capacidad `DICCIONARIOS` sigue reservada por si algún día los paquetes cambian.

## 12. Temporal sin nombre (`O_TMPFILE` y `linkat`): medido y descartado

La idea: crear el temporal sin nombre en la carpeta de destino, escribirlo y darle el nombre final con `linkat` (que falla con `EEXIST` si ya existe: el no sobrescribir se conserva), ahorrando el nombre temporal y el renombrado. Para mantener las garantías hay que **sincronizar los datos antes de que aparezca el nombre**, como hoy (el nombre final solo existe con los datos duraderos): el descriptor tiene que seguir abierto hasta después de la sincronización agrupada, y solo entonces `linkat`.

Medido con `copyza-bench perfil` (rondas 4 y 5, nuevas, en Linux) en el Btrfs de esta máquina, 5000 ficheros de `pequenos`, 8 hilos, dos tandas:

| Camino | Escribir | Sincronizar | Nombrar | Sincronizar | Total |
|---|---:|---:|---:|---:|---:|
| Con nombre (el del motor): crear y escribir, `syncfs`, renombrar, `syncfs` | 0,161-0,188 s | 0,658-0,691 s | 0,228-0,240 s | 0,042-0,078 s | **1,09-1,20 s** |
| Sin nombre en el mismo orden: `O_TMPFILE` y escribir, `syncfs`, `linkat`, `syncfs` | 0,106-0,107 s | 0,687-0,965 s | 0,196-0,208 s | 0,033-0,096 s | **1,02-1,38 s** |
| Sin nombre y `linkat` antes de sincronizar (no cumple la garantía) | 0,163-0,168 s | 0,658-0,808 s | — | — | 0,82-0,98 s |

Escribir sale un 40 % más barato, pero Btrfs se cobra la diferencia al sincronizar, y `linkat` cuesta casi lo mismo que el renombrado: en el orden seguro va de un 6 % mejor a un 15 % peor según la tanda. No gana de forma fiable, así que **no se activa en el motor**. Además obligaría a tener abiertos tantos descriptores como ficheros espera cada grupo de sincronización (hasta 4096, por encima del límite blando habitual de 1024) y a releer para verificar por `/proc/self/fd`. Lo que de verdad cuesta en Btrfs con ficheros pequeños es la sincronización de los metadatos (el árbol de registro), no el nombre temporal. La medida queda en `copyza-bench perfil` para repetirla en ext4 o XFS (caso O3 del [protocolo](../benchmarks/protocolo.md)).

## 13. Windows sin administrador

Pendiente de la Fase 2: sin administrador Copyza va a 270-830 ficheros/s en la CI frente a los 2 400-3 950 de Robocopy `/MT:16`. La causa está medida (benchmarks, «Windows con ficheros pequeños»): sin administrador no se puede vaciar el volumen, y cada fichero necesita su `FlushFileBuffers`, que cuesta ~3 ms mientras otros ficheros se escriben a la vez (251 µs en serie sin escrituras alrededor; con 8 hilos vaciando a la vez, peor: 482 µs). Robocopy no vacía nada: deja los datos en la caché.

Lo que se podría probar es una **barrera**: que los ejecutores dejen de escribir mientras el sincronizador vacía un grupo, para que cada `FlushFileBuffers` cueste los 251 µs de la serie (hasta ~4000/s en teoría). Pero solo se mide en la CI de Windows, cada tanda de «Comparativas» son 30-40 min de runner de Windows y la barrera toca el reparto de trabajo del motor en todos los sistemas; en esta fase no se ha hecho. Queda descrito para la fase que lo retome, con el criterio de medida: `copyza-sin-admin` en `pequenos` y `codigo`, escala 0,1, frente al run 50778294738.

## 14. Validación con la comparativa

Ver «Optimizador (Fase 6)» en [benchmarks](../benchmarks.md): copias de verdad con y sin `--sin-optimizar` y lo que decidió el bucle en cada una.

## 15. Lo que queda fuera

- **Diccionarios de zstd** y **`O_TMPFILE`**: descartados por medida (§11, §12).
- **Windows sin administrador**: la barrera del §13, sin probar.
- **Medir la ventana con diez copias** con `medir.py`: hace falta la ventana en modo release (7-12 min de compilación). La medida del motor solo (§10) deja 61 MB para todo lo que no es la ventana; la ventana en reposo son 23 MiB.
- **Palancas del receptor de red** (hilos de escritura y de verificación): el receptor escribe con los backends de copyza-io, así que el presupuesto de búferes le llega, pero sus hilos no se ajustan.
