# Protocolo para medir en tus máquinas

Medidas de las Fases 2 y 3 que no se pueden hacer en el portátil de desarrollo (no tiene HDD, USB, un segundo disco, Windows ni macOS) ni en la CI (máquinas virtuales con discos compartidos). Es el §4.3 de [diseno/fase2](../diseno/fase2.md) y, para la interfaz (caso 7), el §8.3 de [diseno/fase3](../diseno/fase3.md); los resultados se publican en [benchmarks.md](../benchmarks.md).

Cada caso dice qué preparar, qué ejecutar, cuánto tarda y qué devolver. Se pueden hacer por separado y en cualquier orden. Lo que más falta, por orden: **6** (línea base de Windows y macOS), **4** (Windows NVMe), **2** (HDD) y **3** (USB).

| Caso | Máquina | Qué mide | Tiempo aproximado |
|---|---|---|---|
| [1](#1-ssd-o-nvme-hacia-otro-disco) | Cualquiera con dos discos | Fichero grande ≥ 95 % del límite del disco | 30-45 min |
| [2](#2-disco-duro-hdd) | Cualquiera con un HDD | Orden físico (≥ 1,5× en `pequenos`) y ≥ 2× TeraCopy o rsync | 1,5-3 h |
| [3](#3-usb) | Cualquiera con una memoria USB o un SSD externo | Aviso de caída de velocidad | 30-60 min por dispositivo |
| [4](#4-windows-nvme-ficheros-pequeños) | Windows con NVMe | 100 000 pequeños ≥ 1,5× Robocopy `/MT` y FastCopy | 30-45 min |
| [5](#5-modo-discreto) | Cualquiera con un HDD | Otro programa conserva ≥ 70 % de su velocidad | 20 min |
| [6](#6-línea-base-de-la-fase-0-windows-y-macos) | Windows y macOS | Línea base con Robocopy, FastCopy, TeraCopy, Explorador y Finder | 1-2 h por máquina |
| [7](#7-interfaz-fase-3-pruebas-a-mano) | Linux, Windows y macOS (una memoria USB) | La interfaz: arranque, memoria, bandeja, notificaciones, al terminar, soltar, diálogos, favoritos, lector de pantalla y «reducir movimiento» | 1-1,5 h por máquina |
| [8](#8-integración-con-el-sistema-fase-4-pruebas-a-mano) | Linux (con Nautilus, Dolphin, Thunar o Nemo), Windows y macOS | Menús de los exploradores, Ctrl+V del Explorador, soltar sobre el icono y desinstalación limpia | 30-45 min por máquina |
| [9](#9-integridad-avanzada-fase-8-pruebas-a-mano) | Linux, Windows y macOS (una memoria USB; para F3, un disco con sectores dañados o `dm-error`) | Manifiestos con b3sum/sha256sum, reparar, rescate de un disco dañado y espejo (disco desmontado, mayúsculas, volúmenes y enlaces) | 45-60 min por máquina |
| [10](#10-equipos-emparejados-fase-5-pruebas-a-mano) | Dos equipos de la misma red de casa (cable o wifi) | Descubrimiento mDNS, emparejar con código, copiar por QUIC (velocidad frente a SMB y a rsync por SSH), rechazos, la interfaz | 45-60 min |
| [11](#11-optimizador-fase-6-pruebas-a-mano) | Un HDD o un USB, un portátil con batería y, para O3, un ext4 o XFS | Con y sin optimizar en discos lentos, batería, temporal sin nombre y memoria con diez copias en la ventana | 45-90 min |

## 0. Preparación (una vez por máquina)

**Binarios.** Dos opciones:

- **Compilar** (hace falta Rust, <https://rustup.rs>; en Windows, además, las Build Tools de Visual Studio con «Desarrollo para el escritorio con C++»). Desde la carpeta del repositorio:

  ```sh
  cargo build --release -p copyza-cli -p copyza-bench
  ```

  Quedan en `target/release/` (`copyza` y `copyza-bench`; en Windows, con `.exe`).

- **Descargarlos** del último run del flujo «Comparativas» ([bench.yml](../../.github/workflows/bench.yml)): artefacto `binarios-linux`, `binarios-macos` o `binarios-windows` (con `gh`: `gh run download <id> -n binarios-windows`). En macOS, quitar la cuarentena: `xattr -d com.apple.quarantine copyza copyza-bench` y `chmod +x copyza copyza-bench`.

**`copyza` tiene que estar en el `PATH`**, porque copyza-bench lo lanza por su nombre:

```sh
# Linux y macOS (bash o zsh), en cada terminal nueva:
export PATH="$PWD/target/release:$PATH"
copyza-bench herramientas
```

```powershell
# Windows (PowerShell), en cada ventana nueva:
$env:PATH = "$PWD\target\release;$env:PATH"
copyza-bench herramientas
```

`copyza-bench herramientas` dice qué copiadores encuentra. Para los de otros (rsync, xcp, fcp, FastCopy…) basta con que estén instalados y en el `PATH`; si alguno falta, la tanda se lo salta y lo dice.

**Antes de cada caso:**

- Carga baja: nada compilando, descargando, sincronizando (Dropbox, OneDrive, iCloud) ni indexando. En Linux y macOS, `uptime` < 2.
- Enchufado a la corriente y sin modo de ahorro.
- Anotar la ocupación de cada disco (`df -h` o «Este equipo») y, en Linux, su planificador (`cat /sys/block/<disco>/queue/scheduler`) y si tiene TRIM (`lsblk --discard`: `DISC-MAX` distinto de 0).
- **Caché**: en Linux y macOS, `copyza-bench run --vaciar-cache` la vacía antes de cada copia con `sudo -n` (`drop_caches` o `purge`). Para que no pida contraseña a mitad, ejecutar `sudo -v` justo antes de lanzar la tanda (cada copia renueva el permiso). Sin sudo, en Linux usa `fadvise` (solo datos) y en macOS mide con caché caliente: queda anotado en el JSON. En Windows la caché de lectura no se vacía (se mide con caché caliente), pero la de escritura sí: tras cada copia, copyza-bench vacía la del volumen de destino (como `Write-VolumeCache`) para que todas las herramientas paguen la llegada de los datos al disco. Eso exige **PowerShell como administrador** (clic derecho → «Ejecutar como administrador»); sin él, copyza-bench avisa y mide sin esperar, y Robocopy y FastCopy parecen más rápidos de lo que son. El JSON lo dice en `metodo_sync` (`volumen` o `ninguno`).

**Qué devolver de cada caso:** la carpeta que se indica (`resultados-<caso>`, con el `.json` y `tabla.md`) y un `notas.txt` con esta plantilla. Los JSON no llevan rutas ni nombres de usuario; solo la descripción de `--maquina`, que escribes tú.

```text
Caso:
Fecha:
Sistema y versión:
Procesador y RAM:
Disco de origen (modelo, tipo, conexión, sistema de ficheros, ocupación):
Disco de destino (lo mismo):
Planificador de E/S y TRIM (Linux):
Antivirus y exclusiones (Windows):
Carga antes de empezar (uptime) o «tranquila»:
Medidas a mano (cronómetro), si las hay:
Algo raro durante la medida:
```

En todos los comandos, `<ORIGEN>` y `<DESTINO>` son carpetas tuyas en el disco que toca (por ejemplo, `/mnt/hdd/copyza` o `E:\copyza`). El corpus se genera una vez y se reutiliza.

## 1. SSD o NVMe hacia otro disco

**Objetivo (§2):** un fichero grande se copia a ≥ 95 % del límite de escritura del disco de destino. Hace falta un segundo disco interno o un SSD externo rápido (USB 3.2 o Thunderbolt); en el mismo disco todos los copiadores modernos clonan y no se mide nada.

1. Límite de escritura del destino (4 GiB, sin caché):

   ```sh
   # Linux
   dd if=/dev/zero of=<DESTINO>/prueba bs=4M count=1024 oflag=direct conv=fsync status=progress; rm <DESTINO>/prueba
   # macOS (sin oflag: se cuenta el sync)
   time sh -c 'dd if=/dev/zero of=<DESTINO>/prueba bs=4m count=1024 && sync'; rm <DESTINO>/prueba
   ```

   ```powershell
   # Windows (PowerShell como administrador; D = letra del destino)
   winsat disk -seq -write -drive D
   ```

   Anotar los MB/s en `notas.txt`. Repetirlo tres veces.

2. Corpus en el disco de origen y copia al otro:

   ```sh
   copyza-bench corpus --dir <ORIGEN>/corpus --conjunto grandes --conjunto video
   mkdir -p resultados-1
   sudo -v
   copyza-bench run --corpus <ORIGEN>/corpus --destino <DESTINO>/bench \
     --conjunto grandes --conjunto video --repeticiones 3 --vaciar-cache --verificar \
     --maquina "<modelo origen> -> <modelo destino>, <sistema de ficheros>" \
     --salida resultados-1 | tee resultados-1/tabla.md
   ```

   En Windows, lo mismo en una sola línea, sin `sudo -v` ni `--vaciar-cache`, con `mkdir resultados-1` y con `| Tee-Object resultados-1\tabla.md` en lugar de `| tee …`.

Se compara la columna MB/s de `copyza` en `grandes` con la de `dd`. Unos 30-45 min (9 GiB de corpus y 3 repeticiones de cada copiador).

## 2. Disco duro (HDD)

**Objetivos:** el orden físico de lectura (`--orden-fisico si`) es ≥ 1,5× más rápido que sin él (`no`) en `pequenos` leyendo de un HDD; y muchos ficheros en HDD van ≥ 2× más rápido que TeraCopy (Windows) o que rsync (Linux y macOS).

El corpus va **en el HDD** (origen) y el destino en el SSD interno. Lo ideal es un HDD con uso real; uno recién formateado deja el corpus casi en orden y la ganancia del orden físico será menor (anótalo).

```sh
copyza-bench corpus --dir <HDD>/copyza/corpus --conjunto pequenos --conjunto codigo --conjunto mezcla
mkdir -p resultados-2
sudo -v
copyza-bench run --corpus <HDD>/copyza/corpus --destino <SSD>/copyza-destino \
  --conjunto pequenos --conjunto codigo --conjunto mezcla \
  --herramienta copyza --herramienta copyza-orden-fisico --herramienta copyza-sin-orden-fisico \
  --herramienta rsync --herramienta cp \
  --repeticiones 3 --vaciar-cache --verificar \
  --maquina "HDD <modelo> (<conexión>, <sistema de ficheros>) -> SSD <modelo>" \
  --salida resultados-2 | tee resultados-2/tabla.md
```

En Windows, las herramientas son `copyza`, `copyza-orden-fisico`, `copyza-sin-orden-fisico`, `robocopy` y `robocopy-mt` (sin `--vaciar-cache`). **TeraCopy**, a mano: copiar `<HDD>\copyza\corpus\pequenos` a una carpeta del SSD, cronometrar desde que se pulsa «Copiar» hasta que termina, tres veces, borrando el destino entre una y otra; anotar los tiempos en `notas.txt`. Lo mismo con `codigo`.

Unas 1,5-3 h: generar 100 000 ficheros en un HDD ya lleva 10-20 min, y cada copia de `pequenos` desde el HDD, varios minutos.

**Dos copias a la vez sobre el mismo HDD** (cola por disco físico): con el corpus anterior, la segunda copia tiene que esperar a la primera («En cola: otra copia está usando el mismo disco…») y el total no debe ser peor que una tras otra.

```sh
# Una tras otra
time sh -c 'copyza cp <HDD>/copyza/corpus/codigo <SSD>/c1 && copyza cp <HDD>/copyza/corpus/mezcla <SSD>/c2'
rm -rf <SSD>/c1 <SSD>/c2
# A la vez (dos terminales, o en segundo plano)
time sh -c 'copyza cp <HDD>/copyza/corpus/codigo <SSD>/c1 & copyza cp <HDD>/copyza/corpus/mezcla <SSD>/c2 & wait'
rm -rf <SSD>/c1 <SSD>/c2
```

En Windows: `Measure-Command { copyza cp <HDD>\copyza\corpus\codigo <SSD>\c1; copyza cp <HDD>\copyza\corpus\mezcla <SSD>\c2 }` para una tras otra y, para a la vez, las dos copias en dos ventanas lanzadas al mismo tiempo, cronometrando hasta que acaba la última.

Anotar los dos tiempos (`real`) y si apareció «En cola». Al terminar, borrar `<SSD>/copyza-destino`.

## 3. USB

**Objetivo:** cuando la escritura de una memoria USB o un SSD externo cae (se acaba su caché SLC), Copyza lo avisa **una vez** («la velocidad de escritura cayó de X a Y») y en USB baja a un hilo. Se hace con una memoria barata y, si hay, con un SSD externo.

Hacen falta 20 GiB libres en el USB. El corpus va en el disco interno:

```sh
copyza-bench corpus --dir <SSD>/copyza/corpus-usb --conjunto video --escala 4
mkdir -p resultados-3
# 1. Copyza con los eventos en JSON: el aviso sale como «caida_velocidad»
time copyza cp --json <SSD>/copyza/corpus-usb/video <USB>/video > eventos.jsonl
grep -E 'caida_velocidad|sincronizacion_lenta' eventos.jsonl > resultados-3/avisos.jsonl
rm -rf <USB>/video eventos.jsonl
# 2. Comparativa con los demás (una repetición: cada una escribe 20 GiB)
copyza-bench run --corpus <SSD>/copyza/corpus-usb --destino <USB>/bench --conjunto video \
  --repeticiones 1 --verificar --maquina "USB <modelo>, <conexión>, <sistema de ficheros>" \
  --salida resultados-3 | tee resultados-3/tabla.md
```

En Windows, `Measure-Command { copyza cp --json <SSD>\copyza\corpus-usb\video <USB>\video > eventos.jsonl }` y `Select-String -Path eventos.jsonl -Pattern caida_velocidad,sincronizacion_lenta | ForEach-Object Line > resultados-3\avisos.jsonl`.

Anotar en `notas.txt` el tiempo de la copia 1, cuántos avisos salieron y, si se ve, a qué velocidad iba antes y después (la barra de progreso o el monitor del sistema). `resultados-3/avisos.jsonl` solo lleva el texto de los avisos. Unos 30-60 min por dispositivo (una memoria barata escribe a 10-30 MB/s cuando se le acaba la caché).

El tamaño de bloque (4 MiB en USB y HDD, por clase de disco) no se puede elegir desde la CLI; la comparación de 1 frente a 4 MiB queda pendiente de una opción de medida.

## 4. Windows NVMe: ficheros pequeños

**Objetivo (§2):** 100 000 ficheros pequeños en NVMe ≥ 1,5× más rápido que Robocopy `/MT` y que FastCopy.

FastCopy: instalarlo (<https://fastcopy.jp>) y añadir su carpeta al `PATH` (`$env:PATH += ";C:\Program Files\FastCopy"`), o se salta. En **PowerShell como administrador** (para que copyza-bench vacíe la caché de escritura tras cada copia; ver «Antes de cada caso»), en el disco interno:

```powershell
copyza-bench corpus --dir C:\copyza\corpus --conjunto pequenos --conjunto codigo
mkdir resultados-4-defender
copyza-bench run --corpus C:\copyza\corpus --destino C:\copyza\destino --conjunto pequenos --conjunto codigo --herramienta copyza --herramienta copyza-sin-verificar --herramienta copyza-sin-admin --herramienta robocopy --herramienta robocopy-mt --herramienta fastcopy --repeticiones 3 --verificar --maquina "Windows, NVMe <modelo>, NTFS, Defender activo" --salida resultados-4-defender | Tee-Object resultados-4-defender\tabla.md
```

Como administrador, Copyza hace duradero cada grupo de ficheros con un solo vaciado del volumen; `copyza-sin-admin` mide lo que pasa sin serlo (cada fichero se vacía por su cuenta, de uno en uno), que es lo que verá quien copie desde una ventana normal.

Después, **con exclusión de Defender** en `C:\copyza` (Seguridad de Windows → Protección contra virus y amenazas → Administrar la configuración → Exclusiones → Agregar una carpeta), repetir con `--salida resultados-4-exclusion` y `--maquina "…, exclusión de Defender en C:\copyza"`. **Quitar la exclusión al terminar** y borrar `C:\copyza`.

Unos 30-45 min. La caché de lectura va caliente en las dos tandas (Windows no tiene forma fiable de vaciarla sin reiniciar); la de escritura se vacía tras cada copia.

## 5. Modo discreto

**Objetivo:** con `copyza cp --discreto` copiando, otro programa que lee del mismo disco conserva ≥ 70 % de la velocidad que tiene a solas, y la copia sigue avanzando. Con un HDD (es donde más se nota) y el planificador por defecto de la distribución.

Linux, con el corpus del caso 2 en el HDD y un fichero grande cualquiera del HDD (≥ 2 GB, por ejemplo uno de `grandes`, que se genera con `copyza-bench corpus --dir <HDD>/copyza/corpus --conjunto grandes`):

```sh
# 1. El lector a solas (velocidad de referencia): anotar los MB/s del final
dd if=<HDD>/fichero-grande of=/dev/null bs=1M iflag=direct status=progress
```

2. Con Copyza copiando en modo discreto. En una terminal:

   ```sh
   time copyza cp --discreto <HDD>/copyza/corpus/mezcla <SSD>/discreto
   ```

   y, unos 10 s después, en otra, el mismo `dd` del paso 1. Anotar sus MB/s y el tiempo de la copia. Después, `rm -rf <SSD>/discreto`.

3. Igual que el 2 pero **sin** `--discreto`, para comparar. Después, `rm -rf <SSD>/discreto`.

En macOS, el `dd` sin `iflag=direct` y con `sudo purge` antes de cada uno. En Windows, como lector, `Measure-Command { robocopy <HDD>\carpeta C:\tmp-lector fichero-grande /J }` (`/J` lee sin caché; MB/s = tamaño entre segundos), borrando `C:\tmp-lector` después de cada uno.

Anotar las tres velocidades del lector y el tiempo de las dos copias. Unos 20 min.

## 6. Línea base de la Fase 0 (Windows y macOS)

La tabla de la Fase 0 solo tiene Linux. Esto la completa con los copiadores de cada sistema y pone a Copyza al lado. Origen y destino en el disco interno.

**Windows** (PowerShell como administrador; FastCopy en el `PATH` como en el caso 4):

```powershell
copyza-bench corpus --dir C:\copyza\corpus
mkdir resultados-6-windows
copyza-bench run --corpus C:\copyza\corpus --destino C:\copyza\destino --repeticiones 3 --verificar --maquina "Windows <versión>, NVMe <modelo>, NTFS, Defender activo" --salida resultados-6-windows | Tee-Object resultados-6-windows\tabla.md
```

Sin `--herramienta` mide todo lo que encuentre del catálogo de Windows (Copyza y sus variantes, Robocopy, Robocopy `/MT:16`, FastCopy). Unos 60-90 min. **A mano**, con cronómetro y tres repeticiones de cada uno, `pequenos` y `grandes` con:

- **Explorador**: abrir `C:\copyza\corpus`, copiar la carpeta (Ctrl+C) y pegarla (Ctrl+V) en `C:\copyza\manual`; desde que se pega hasta que se cierra el diálogo. Borrar `C:\copyza\manual` (Mayús+Supr) entre una y otra.
- **TeraCopy**: lo mismo, con TeraCopy como copiador.

**macOS** (Terminal):

```sh
copyza-bench corpus --dir ~/copyza/corpus
mkdir -p resultados-6-macos
sudo -v
copyza-bench run --corpus ~/copyza/corpus --destino ~/copyza/destino --repeticiones 3 \
  --vaciar-cache --verificar --maquina "macOS <versión>, <modelo de Mac>, APFS" \
  --salida resultados-6-macos | tee resultados-6-macos/tabla.md
```

Mide Copyza y sus variantes, `cp`, rsync y `ditto` (y xcp o fcp si están). Unos 60-90 min. **Finder**, a mano: duplicar `pequenos` y `grandes` arrastrándolos con ⌥ a `~/copyza/manual`, tres veces cada uno, desde que se suelta hasta que desaparece la barra de progreso; borrar el destino y vaciar la papelera entre una y otra.

Al terminar, borrar `C:\copyza` o `~/copyza` (unos 15 GiB de corpus).

## 7. Interfaz (Fase 3): pruebas a mano

Todo lo de la ventana que no se puede probar en la CI ni sin pantalla (§8 de [diseno/fase3](../diseno/fase3.md)): una lista única con lo que dejaron pendiente los paquetes F, G, H, J y K, más las medidas de §8.3. Las cifras de este portátil están en [benchmarks.md](../benchmarks.md#interfaz-fase-3); esto completa Windows y macOS y lo que aquí solo se puede ver a mano.

**Preparación.** Compilar la interfaz además de la CLI (en Windows, con las mismas Build Tools del §0):

```sh
cargo build --release -p copyza-app -p copyza-cli
```

Queda `target/release/copyza-app` (`copyza-app.exe` en Windows). Hace falta una carpeta `<ORIGEN>` de unos 500 MB con varios ficheros (por ejemplo, `copyza-bench corpus --dir <ORIGEN> --conjunto mezcla --escala 0.1`), una carpeta `<DESTINO>` vacía y, para P5 y P9, una memoria USB. Para tener tiempo de mirar, las copias van frenadas a 5 MB/s con `COPYZA_LIMITE`:

```sh
# Linux y macOS
COPYZA_LIMITE=5000000 target/release/copyza-app <ORIGEN> <DESTINO>
```

```powershell
# Windows (PowerShell)
$env:COPYZA_LIMITE = 5000000; .\target\release\copyza-app.exe <ORIGEN> <DESTINO>
```

Cada prueba es independiente; si una falla, se anota y se sigue. **Qué devolver**: el `notas.txt` del §0 con, por cada prueba, «bien», «mal: lo que pasó» o «no probada», y el sistema y su versión. En la columna «Dónde», L = Linux (este portátil: Hyprland, Waybar y mako), W = Windows, M = macOS.

| # | Prueba | Dónde | Pendiente de |
|---|---|---|---|
| P1 | Arranque y memoria | W, M | §8.3 |
| P2 | Bandeja: icono, menú y descripción | L, W, M | G |
| P3 | Notificaciones | L, W, M | G, H |
| P4 | Suspensión impedida durante la copia | L, W, M | G |
| P5 | Al terminar: expulsar la memoria USB | L, W, M | H |
| P6 | Al terminar: suspender y apagar | L, W, M | H |
| P7 | Soltar ficheros desde el explorador | W, M, L con X11 | F |
| P8 | Diálogos «Abrir…» y «Elegir destino» y pegar rutas | L, W, M | F |
| P9 | Favoritos con una memoria USB | L, W, M | J |
| P10 | Lector de pantalla | L (Orca), W (Narrador), M (VoiceOver) | K |
| P11 | «Reducir movimiento» del sistema | L, W, M | K |
| P12 | Ventana nueva: pestañas y atajos | L, W, M | R3, R8 |
| P13 | Varias copias: columna, arrastre y «Empezar ya» | L, W, M (un HDD o una memoria USB) | R3, R6 |
| P14 | La cola: arrastrar, el grupo, quitar y deshacer | L, W, M | R4 |
| P15 | Registro | L, W, M | R5 |
| P16 | Ajustes, con el límite en caliente | L, W, M | R7 |

Las pruebas P12 a P16 son las de la ventana del rediseño ([diseno/fase3-rediseno](../diseno/fase3-rediseno.md)). Desde ella, donde las anteriores dicen «tarjeta» se lee «detalle de la copia» y «nivel 2» es «Con gráfica»: los niveles (Ctrl+1 a Ctrl+3 sobre la tarjeta) ya no existen, y Ctrl+1, Ctrl+2 y Ctrl+3 cambian de pestaña.

**Humo y medidas en el portátil, sin pantalla.** Antes de las pruebas a mano en Linux, y siempre que un agente toque la ventana, se pasa [`crates/copyza-app/humo/local.sh`](../../crates/copyza-app/humo/local.sh): `local.sh humo` (primer fotograma y `escritorio.sh`, como `prueba-rama.yml`) y `local.sh medir [opciones de medir.py]` (las medidas de [benchmarks.md](../benchmarks.md#interfaz-fase-3)). Corre en Xvfb, sin el `WAYLAND_DISPLAY` del usuario, con un bus de sesión mínimo (`humo/bus-minimo.conf`: sin carpetas de servicios, así que no arranca ni el portal ni AT-SPI, que sin Wayland revientan y dejan volcados) y con HOME y las carpetas XDG temporales; al final compara `coredumpctl` con lo que había al empezar y falla si hay algún volcado nuevo. **No lanzar `dbus-run-session` a secas ni abrir ventanas en el Hyprland del usuario**: cada volcado de los servicios que arranca sale en Omarchy como un crash.

```sh
cargo build -p copyza-app && crates/copyza-app/humo/local.sh humo
cargo build --release -p copyza-app -p copyza-cli && crates/copyza-app/humo/local.sh medir --salida linux.json
```

**Copias a mano con la CLI** (también desde un agente): con `--diarios <carpeta temporal>`, o con `HOME` y `XDG_STATE_HOME` temporales. Sin eso, cada copia deja una entrada en el historial del usuario (la pestaña Registro) y, si se corta, un diario que la ventana ofrece reanudar.

### P1. Arranque y memoria (Windows y macOS)

Con la aplicación cerrada:

```sh
python3 crates/copyza-app/medir/arranque.py target/release/copyza-app
```

En Windows, `python crates\copyza-app\medir\arranque.py target\release\copyza-app.exe`. Abre y cierra la ventana 11 veces (cada una, una fracción de segundo) y escribe la mediana del arranque **en caliente**. Meta: ≤ 200 ms.

- **En frío**, macOS: `sudo -v` y luego lo mismo con `--frio` (vacía la caché con `purge` antes de cada arranque). Windows: reiniciar, esperar 2 min sin tocar nada y ejecutar `arranque.py ... --frio --repeticiones 1`; tres veces (tres reinicios), o una si no hay tiempo. Meta: ≤ 400 ms.
- **Memoria en reposo**: abrir `copyza-app` sin argumentos, esperar 10 s y anotar, en Windows, el Administrador de tareas → Detalles → columna «Memoria (espacio de trabajo privado)» (añadirla con clic derecho en las columnas si no está); en macOS, el Monitor de Actividad → Memoria → columna «Memoria». Luego, con la copia frenada de la preparación en marcha y la tarjeta en el nivel 2 (Ctrl+3 con la tarjeta enfocada), la misma columna a los 10 s. Metas: < 60 MB en reposo y < 70 MB copiando.

### P2. Bandeja

Con la copia frenada en marcha:

1. Aparece el icono de Copyza en la bandeja (Linux: en Waybar; Windows: junto al reloj, quizá dentro de «^»; macOS: en la barra de menús). Al pasar el ratón, la descripción dice «Copyza · NN %».
2. El menú del icono tiene «Mostrar Copyza», «Pausar todas» y «Salir». «Pausar todas» pausa la copia (la tarjeta dice «En pausa») y el mismo elemento pasa a «Reanudar todas».
3. Cerrar la ventana con la X: la ventana desaparece, el icono sigue y sale la notificación «Copyza sigue copiando» (solo la primera vez). «Mostrar Copyza» la vuelve a traer.
4. «Salir» con la copia en marcha pide confirmación en la ventana; con «Salir y cancelar», el proceso termina y el icono desaparece (la copia queda para reanudar la próxima vez).

### P3. Notificaciones

1. Al terminar una copia sale «Copia terminada» con el destino. Con la ventana oculta en la bandeja también.
2. Una copia con un conflicto (copiar dos veces la misma carpeta al mismo destino cambiando antes un fichero del origen) termina el resto y avisa con «La copia te espera».
3. Anotar a nombre de quién sale: en macOS sale como «Finder» y en Windows como «PowerShell» o «Windows PowerShell» mientras no haya instaladores (Fase 7). Es lo esperado; anotar si no sale nada.

### P4. Suspensión impedida

Durante la copia frenada, y otra vez con la copia en pausa y al terminar:

- Linux: `systemd-inhibit --list --no-pager` lista Copyza copiando; en pausa o terminada, ya no.
- macOS: `pmset -g assertions` lista una aserción de `copyza-app` («Copiando ficheros»); en pausa o terminada, no.
- Windows (PowerShell como administrador): `powercfg /requests` lista `copyza-app.exe` en «SYSTEM» o «EXECUTION»; en pausa o terminada, no.

### P5. Al terminar: expulsar la memoria USB

1. Copia frenada **hacia la memoria USB**. En la tarjeta, «Al terminar» → «Expulsar el disco» (solo se ofrece si el destino es extraíble: comprobar que con un destino interno no sale).
2. Al terminar, la memoria se expulsa sola (Linux: desaparece de `lsblk` o el gestor de ficheros; Windows: el sonido de quitar el dispositivo y desaparece la letra; macOS: desaparece del Finder) y sale una notificación.
3. Repetir con una ventana del explorador abierta **dentro** de la memoria (en Windows, un fichero de la memoria abierto en el Bloc de notas): el sistema se niega y la notificación dice el motivo; Copyza no reintenta solo.
4. Una copia cancelada o con errores no expulsa.

### P6. Al terminar: suspender y apagar

**Guardar todo antes**: esto suspende y apaga la máquina de verdad.

1. Copia frenada; en la ventana, «Cuando terminen todas» → suspender el equipo. Al terminar empieza una cuenta atrás de 60 s en la ventana. Pulsar «Cancelar la suspensión»: no suspende.
2. Repetir sin cancelar: a los 60 s el equipo se suspende.
3. Con dos copias, una en pausa: al terminar la otra **no** empieza la cuenta atrás (tampoco si una espera decisiones o está en cola).
4. «Apagar», una vez, sin cancelar: el equipo se apaga sin forzar los programas abiertos (macOS puede pedir permiso para controlar «System Events» la primera vez: aceptarlo y anotarlo).

### P7. Soltar ficheros desde el explorador

Con la ventana vacía (sin copias), arrastrar dos ficheros y una carpeta desde el Explorador de Windows, el Finder o, en Linux, un gestor de ficheros:

- **Windows y macOS**: la zona «Suelta aquí ficheros o carpetas…» se resalta, y al soltar se abre la nueva copia con esos tres orígenes. Probar también con una ruta con espacios y acentos.
- **Linux con X11** (o XWayland: `WINIT_UNIX_BACKEND=x11 copyza-app`): lo mismo, desde Nautilus, Dolphin o Thunar.
- **Linux con Wayland** (lo normal aquí): winit 0.30 no recibe ficheros soltados; la zona dice «Aquí no se pueden soltar ficheros (Wayland)…» y ofrece «Abrir…» y «Pegar rutas». Comprobar que lo dice.

### P8. Diálogos y portapapeles

1. «Nueva copia» (Ctrl+N) → «Abrir…»: sale el diálogo del sistema (Linux: el del portal, sin GTK propio; Windows y macOS: el nativo), se pueden elegir varios ficheros y la ventana no se congela mientras está abierto. Lo mismo para elegir el destino.
2. Copiar dos ficheros en el explorador (Ctrl+C o Cmd+C) y, en la ventana de Copyza, Ctrl+V (Cmd+V en macOS): salen como orígenes. Lo mismo copiando como texto dos rutas, una por línea, desde un editor.

### P9. Favoritos con una memoria USB

1. Con la memoria conectada, nueva copia con destino en una carpeta de la memoria → «☆ Guardar como favorito».
2. Quitar la memoria (expulsándola antes): en la ventana vacía y en la nueva copia, el favorito sale atenuado y explica «El disco «…» no está conectado».
3. Conectarla otra vez: en 5 s o menos vuelve a estar disponible. Anotar el nombre del disco que enseña (en Windows y macOS no se ha visto aún qué modelo da el sistema).
4. Un perfil con «Al terminar: expulsar el disco» y ese favorito como destino: al terminar la copia, la memoria se expulsa.

### P10. Lector de pantalla

Es el protocolo del paquete K (§7.K de [diseno/fase3](../diseno/fase3.md)):

1. Español: abrir sin variables de idioma (o con el sistema en español); inglés: `LANG=en_US.UTF-8 copyza-app` en Linux, o el idioma «English» en Ajustes (Ctrl+,) y volver a abrir, en los tres. Lanzar la copia frenada hacia una carpeta donde algún fichero ya exista y sea distinto (para que haya conflicto).
2. **Orca** (Linux, `orca`), **Narrador** (Windows, Ctrl+Win+Intro) y **VoiceOver** (macOS, Cmd+F5): con Tab hasta la tarjeta, el lector dice el grupo («Copia a «…», 42 %, Quedan unos 3 min»); la barra se lee como «Progreso de la copia, 42 %» y **no habla sola** mientras avanza. Tab recorre, en este orden, los niveles, Pausar, Cancelar e Historial; Espacio pausa con el foco en la tarjeta.
3. Al llegar el primer conflicto, el lector dice sin mover el foco «… 1 conflicto espera tu decisión»; al terminar, «Copia a «…»: completada.». En el panel de conflictos, cada fila se lee con su nombre y sus botones («Saltar «foto.jpg»»).
4. Anotar por sistema qué se leyó bien, qué no y la versión del lector. En VoiceOver, sobre todo, si anuncia la región viva (fin y conflictos): es lo menos probado de Slint.

### P11. «Reducir movimiento» del sistema

1. Activarlo en el sistema: Linux, `gsettings set org.gnome.desktop.interface enable-animations false` (o el ajuste de accesibilidad del escritorio; con xdg-desktop-portal ≥ 1.20, `org.freedesktop.appearance reduced-motion`); Windows, Configuración → Accesibilidad → Efectos visuales → «Efectos de animación» desactivado; macOS, Ajustes del Sistema → Accesibilidad → Pantalla → «Reducir movimiento».
2. Abrir Copyza **después** de cambiarlo (se lee al arrancar) con la copia frenada: la barra salta de valor en valor en lugar de deslizarse y al desplegar un nivel (Ctrl+3) la tarjeta cambia de alto de golpe.
3. Desactivarlo, volver a abrir: la barra se desliza y el despliegue se anima. Volver a dejar el ajuste del sistema como estaba (Linux: `gsettings reset org.gnome.desktop.interface enable-animations`).

### P12. Ventana nueva: pestañas y atajos

1. Abrir `copyza-app` sin argumentos: tres pestañas, **Copias**, **Registro** y **Ajustes**; a la derecha, la velocidad total y «+ Nueva copia». Sin copias, Copias enseña la zona para soltar y los favoritos.
2. Ctrl+1, Ctrl+2 y Ctrl+3 van a cada pestaña; Ctrl+RePág y Ctrl+AvPág, a la de al lado; Ctrl+H, a Registro, y Ctrl+, a Ajustes. Con Tab se llega a todo y el foco se ve.
3. Lanzar la copia frenada de la preparación. La pestaña Copias lleva el número de copias en marcha («Copias 1») y, con una sola copia, no hay columna a la izquierda: el detalle ocupa todo.
4. El detalle: título y ruta, Pausar y Cancelar; la barra total con porcentaje, bytes, ficheros, velocidad y lo que falta; las barras finas del **fichero grande en curso** y del **grupo de pequeños**; la **gráfica de los últimos 60 s** con ejes (MB/s y tiempo), la velocidad real, las capacidades del origen y del destino en discontinua y la franja de qué frenaba; la fila «Origen lee / Por fichero / Destino escribe» con la que frena resaltada y su frase; y el desplegable «Detalles técnicos». Al frenar con `COPYZA_LIMITE`, la frase dice que frena el límite.
5. Pausar: la barra se para, el botón pasa a Reanudar y la velocidad total baja a 0 en un par de segundos. Reanudar sigue donde iba.

### P13. Varias copias: columna, arrastre y «Empezar ya»

Los turnos solo aplican a discos que no ganan nada copiando dos cosas a la vez: **HDD y memorias USB**. En un SSD o NVMe las copias van a la vez y no hay «Empezar ya».

1. Lanzar dos copias frenadas hacia el **mismo** HDD o memoria USB (dos `copyza-app <ORIGEN> <DESTINO_n>` seguidos: la segunda se suma a la ventana abierta). Aparece la columna a la izquierda con una entrada por copia (título, barra fina y estado o lo que falta); la segunda dice «En espera» y su detalle explica que usa el mismo disco.
2. **Empezar ya**: en el detalle de la que espera, «Empezar ya». Arranca sin esperar y las dos copian a la vez.
3. **Arrastrar en la columna**: con otra pareja de copias hacia el mismo disco, arrastrar la que espera por encima de la que copia. La de arriba arranca; la otra termina el fichero que llevaba y pasa a «En espera por prioridad» (sin perder nada). Con el teclado: foco en una entrada de la columna, Alt+↑ y Alt+↓. Al terminar la de arriba, la otra sigue sola.
4. La × de una entrada cancela esa copia (si es un movimiento, pide confirmación); Ctrl+↑ y Ctrl+↓ eligen la copia de al lado. Con una sola copia, la columna vuelve a desaparecer.

### P14. La cola: arrastrar, el grupo, quitar y deshacer

Preparar un origen con ficheros grandes y pequeños, por ejemplo `copyza-bench corpus --dir <ORIGEN> --conjunto mezcla --escala 0.1`, y lanzarlo frenado a 5 MB/s. En Ajustes, «Cada copia nueva se abre» → **Con gráfica y cola** (o desplegar «Cola» en el detalle).

1. Arriba, fijas: el **fichero grande en curso** con su barra y el grupo **«Ficheros pequeños · EN PARALELO»** con su número, su peso y su barra; se pliega y se despliega. Debajo, los grandes pendientes por peso, de mayor a menor, con su posición. La lista va fluida al bajar con la rueda aunque tenga miles de filas.
2. **Arrastrar** una fila por su asa: sale una línea de inserción y la zona «al final»; al soltarla, el fichero queda en su sitio nuevo y, al llegarle el turno, se copia en ese orden. Marcar tres filas y arrastrar una: se mueven las tres. Aparece «Volver al orden automático»; pulsarlo devuelve el orden por peso.
3. **El grupo**: soltar un grande sobre el grupo morado lo mete en él (su número sube); arrastrar un hijo del grupo a la cola normal lo saca. Con teclado: marcar con la casilla y «Meter en pequeños» o «Sacar de pequeños».
4. **Quitar y deshacer**: marcar dos filas y «Quitar de la copia». No pide confirmación: sale «2 quitados de la copia» con **Deshacer**; pulsarlo los devuelve a su sitio. Quitar otros dos y dejar pasar el aviso: quedan en «Quitados», de donde «Devolver» (o «Devolver todos») los repone. Al terminar, el informe los cuenta como saltados por ti y no están en el destino.
5. **Con teclado**, sin ratón: Tab hasta la cola, flechas, RePág, AvPág, Inicio y Fin para moverse, Espacio para marcar, Supr para quitar los marcados y Esc para desmarcar, y en la barra Al principio, Al final, Meter en pequeños, Sacar de pequeños, Quitar de la copia y Desmarcar. El lector de pantalla (P10) lee cada fila con su nombre, peso y posición.
6. Las filas ya empezadas o terminadas no se mueven: si se suelta una que justo empezó, vuelve sola a su sitio en la siguiente instantánea (como mucho, un cuarto de segundo).

### P15. Registro

Hace falta haber hecho unas cuantas copias: una completa, una cancelada y una con errores (por ejemplo, con un fichero sin permiso de lectura en el origen).

1. Pestaña **Registro** (Ctrl+2): a la izquierda, las copias agrupadas por día, con el buscador y los filtros **Todas**, **Con errores** y **Canceladas**. Buscar por un trozo de la carpeta o del disco filtra mientras se escribe.
2. Al elegir una copia: el resultado; Repetir, Reintentar errores, Seguir donde se quedó (solo en la cancelada), Exportar y Borrar; las cinco cifras (copiado, ficheros, velocidad media, pico y verificación); la **gráfica de toda la copia** con la media, las marcas de pausa y cancelación, la franja de cuellos y el reparto en %; y las pestañas **Errores** (con Reintentar y Abrir carpeta), **Decisiones** y **Eventos**.
3. «Repetir» abre la nueva copia con los mismos orígenes y destino; «Reintentar errores», solo con los ficheros que fallaron; «Seguir donde se quedó» reanuda la cancelada sin volver a copiar lo hecho.
4. «Exportar» deja el informe (y el manifiesto, si lo hubo) en la carpeta elegida; «Borrar» quita la entrada del registro.
5. Una copia hecha con una versión anterior de Copyza sale con el aviso de que no guardaba la gráfica, las decisiones ni los eventos.

### P16. Ajustes, con el límite en caliente

1. Pestaña **Ajustes** (Ctrl+3): una columna de grupos y, a la derecha, filas «etiqueta y ayuda | control». No hay botón de guardar: cada cambio se guarda solo («Los cambios se guardan solos y valen desde ya»).
2. **Límite en caliente**: con la copia frenada **sin** `COPYZA_LIMITE` (que manda sobre el ajuste) y la velocidad en cientos de MB/s, escribir 5 en «Límite de velocidad» (MB/s). En un par de segundos la gráfica baja a ~5 MB/s **en la copia que ya va**; borrar el valor la deja otra vez sin límite. Un valor que no es un número da su aviso en la misma fila y no cambia nada.
3. «Cada copia nueva se abre» (Simple, Con gráfica, Con gráfica y cola), verificación, orden de la cola, «Cuenta como pequeño por debajo de» y el manifiesto valen **desde la copia siguiente**: lanzar otra y comprobarlo (por ejemplo, con orden «como en el origen» la cola sale en el orden de la carpeta, y con el umbral en 0 no hay grupo de pequeños).
4. «Guardar las copias durante» 30 días, 90 días, 1 año o siempre: al acortarlo, las copias más antiguas desaparecen ya del Registro y lo dice.
5. Tema (el del sistema, claro, oscuro) cambia al momento; el idioma, desde el próximo arranque. Cerrar y volver a abrir: todo sigue como se dejó.
6. «Al terminar cada copia» y «Cada tanda, cuando terminen todas» ofrecen lo mismo que en P5 y P6.

## 8. Integración con el sistema (Fase 4): pruebas a mano

Lo de [diseno/fase4](../diseno/fase4.md) que la CI no puede ver: que los menús salgan de verdad en cada explorador y que lancen la ventana con lo elegido. La CI ya comprueba lo que se escribe (ficheros y registro, en un HOME y una clave de pruebas), que `quitar` lo deja todo como estaba, que el portapapeles de Windows se lee bien y, en macOS, que Automator ejecuta el servicio.

**Preparación.** Compilar la CLI y la interfaz (`cargo build --release -p copyza-cli -p copyza-app`); `copyza integrar` busca `copyza-app` junto a `copyza` (o `--app RUTA`). Antes de empezar, `copyza integrar estado` tiene que decir «no instalado» en todo. **Qué devolver**: como en el caso 7, por cada prueba «bien», «mal: lo que pasó» o «no probada», con el sistema, su versión y el gestor de ficheros.

| # | Prueba | Dónde |
|---|---|---|
| I1 | Menú contextual: copiar y mover lo seleccionado | L (cada gestor que haya), W, M |
| I2 | «Copiar aquí» / «Pegar con Copyza» en una carpeta | L, W, M |
| I3 | Ctrl+V del Explorador con `--sustituir-pegado` | W |
| I4 | Soltar sobre el icono | L (dock o lanzador que acepte soltar), W |
| I5 | Quitar y comprobar que todo queda como estaba | L, W, M |

### I1. Menú contextual: copiar y mover lo seleccionado

1. `copyza integrar instalar` (en Linux instala los gestores que encuentra en el `PATH` y el `.desktop`; se puede elegir con `--gestor`). Dice qué escribió.
2. Abrir el explorador (cerrarlo antes del todo si ya estaba abierto: Nautilus con `nautilus -q`, Dolphin y Thunar cerrando todas sus ventanas; Finder lee los servicios al momento con `pbs -update`, que ya lanza `instalar`).
3. Seleccionar **varios** ficheros y una carpeta, menú contextual:
   - Nautilus: «Copiar con Copyza…» en el primer nivel si está nautilus-python, o en el submenú **Scripts** si no.
   - Dolphin, Thunar y Nemo: en el primer nivel.
   - Finder: en **Servicios** (o «Acciones rápidas»), al final del menú.
   - Windows 10: en el primer nivel; Windows 11: en «Mostrar más opciones» (Mayús+F10). El primer nivel del menú nuevo de Windows 11 necesita un paquete MSIX firmado: Fase 7.
4. «Copiar con Copyza…» abre la ventana con **«Nueva copia»** y los orígenes elegidos, **todos** (en Windows el Explorador lanza un proceso por elemento y la instancia única los junta; con 20 o más ficheros, comprobar que no falta ninguno y que no sale un aviso de «¿abrir 20 elementos?»). Pide el destino; elegirlo y copiar.
5. «Mover con Copyza…»: lo mismo, con «Mover» marcado.
6. Con la ventana ya abierta, repetir: no se abre otra, la misma se pone delante.
7. **Windows**: que no aparezca ninguna ventana de consola negra al lanzar desde el menú (el binario release no tiene consola).

### I2. «Copiar aquí» / «Pegar con Copyza» en una carpeta

1. Linux y macOS: clic derecho en el **fondo** de una carpeta (o sobre una carpeta) → «Copiar aquí con Copyza…»: se abre «Nueva copia» con esa carpeta como destino y sin orígenes. Añadirlos y copiar.
2. Windows: copiar ficheros en el Explorador (Ctrl+C), clic derecho en el fondo de otra carpeta → **«Pegar con Copyza»**: empieza a copiar ahí sin preguntar nada.
3. Windows: **cortar** (Ctrl+X) y «Pegar con Copyza»: los **mueve**. «Mover aquí con Copyza» mueve aunque se hayan copiado.
4. Windows: «Pegar con Copyza» sobre una carpeta (no el fondo) pega dentro de ella; y en la raíz de una unidad (`D:\`) también.
5. Windows: con el portapapeles sin ficheros (copiar un texto), «Pegar con Copyza» abre «Nueva copia» hacia esa carpeta.

### I3. Ctrl+V del Explorador con `--sustituir-pegado` (Windows)

1. `copyza integrar instalar --sustituir-pegado`. En el Administrador de tareas aparece un `copyza-app.exe` más (el del pegado, sin ventana, unos pocos MB).
2. Copiar ficheros (Ctrl+C), ir a otra carpeta, **Ctrl+V**: pega Copyza, no el Explorador.
3. Lo que **no** debe tomar Copyza (pega o escribe el Explorador como siempre): Ctrl+V con texto copiado; Ctrl+V en la barra de direcciones, en el buscador y al renombrar un fichero; Ctrl+V en «Este equipo», «Acceso rápido» o una biblioteca (carpetas virtuales: el Explorador pega solo); Ctrl+Mayús+V; Ctrl+V en el escritorio.
4. Con pestañas (Windows 11): Ctrl+V pega en la pestaña que se ve.
5. Cerrar la sesión y volver a entrar: sigue funcionando (arranca con la sesión).
6. Matar el proceso del pegado desde el Administrador de tareas: Ctrl+V vuelve a ser el del Explorador al instante, sin reiniciar nada.
7. `copyza integrar instalar` (sin la opción): en unos 5 s el proceso del pegado se cierra solo y Ctrl+V vuelve a ser el del Explorador.

### I4. Soltar sobre el icono

1. Linux: con `copyza integrar instalar --gestor escritorio`, Copyza sale en el menú de aplicaciones. Soltar ficheros sobre su icono en un dock que lo permita (el de GNOME o el gestor de tareas de KDE) abre «Nueva copia» con ellos. «Abrir con → Copyza» sobre una carpeta, igual. Comprobar que **abrir una carpeta con doble clic sigue abriendo el gestor de ficheros** (Copyza no debe pasar a ser el programa por defecto de las carpetas).
2. Windows: soltar ficheros sobre `copyza-app.exe` (o sobre un acceso directo a él): «Nueva copia» con ellos. Un solo elemento siempre va a «Nueva copia»; con varios, el último se toma como destino si es una carpeta, como `copyza-app ORIGEN... DESTINO` (mejor usar un acceso directo con `--nueva` en sus argumentos).
3. macOS: soltar sobre el icono del Dock necesita `Copyza.app` (Fase 7): no se prueba aún.

### I5. Quitar y comprobar que todo queda como estaba

1. Si se usa Thunar, antes de instalar copiar `~/.config/Thunar/uca.xml` (si existe) a otro sitio para comparar.
2. `copyza integrar quitar`: dice qué quitó. `copyza integrar estado`: «no instalado» en todo.
3. Los menús ya no salen (reabrir los exploradores). Las acciones propias del usuario siguen ahí (Thunar: comparar `uca.xml` con la copia: tiene que ser igual; si no existía, no debe existir).
4. Windows: el menú del Explorador ya no tiene las entradas, Ctrl+V es el del Explorador y en `regedit`, `HKCU\Software\Classes\AllFilesystemObjects\shell`, `HKCU\Software\Copyza` y el valor `CopyzaPegado` de `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` ya no tienen nada de Copyza.
5. macOS: `~/Library/Services` ya no tiene los tres `.workflow`.


## 9. Integridad avanzada (Fase 8): pruebas a mano

Lo que los tests no pueden hacer en la CI: discos que fallan de verdad,
sistemas de ficheros que no distinguen mayúsculas, volúmenes montados dentro
del destino y el caso del disco desmontado. Diseño en
[diseno/fase8](../diseno/fase8.md). **Antes de cada prueba con datos
propios, copia de seguridad.** Todo con `--diarios` en una carpeta de pruebas.

### F1. Manifiesto compatible con b3sum y sha256sum

1. `copyza manifiesto CARPETA -o /tmp/m.blake3` y `copyza manifiesto CARPETA -o /tmp/m.sha256`.
2. Desde CARPETA: `b3sum --check /tmp/m.blake3` y `sha256sum -c /tmp/m.sha256` (en macOS, `shasum -a 256 -c`; en Windows, comparar con `Get-FileHash` dos o tres ficheros): todo «OK», también con nombres con espacios, acentos y emojis.
3. Añadir un fichero y cambiar otro: `copyza verificar --manifiesto /tmp/m.blake3 CARPETA` da el distinto como error y el nuevo como sobrante (código 1).

### F2. Reparar con el registro de recuperación

1. `copyza manifiesto --recuperacion 10 CARPETA -o CARPETA/../m.blake3` (CARPETA con unos cientos de MB, de una copia de prueba).
2. Estropear a mano un fichero grande (por ejemplo, `dd if=/dev/urandom of=FICHERO bs=4096 count=2 seek=100 conv=notrunc`), borrar uno pequeño y truncar otro.
3. `copyza reparar --comprobar CARPETA --manifiesto ../m.blake3`: los tres «reparable»; no cambia nada.
4. `copyza reparar CARPETA --manifiesto ../m.blake3`: los tres «reparado» y `b3sum --check` da todo «OK».
5. Estropear más de lo que cubre el 10 % (todo un fichero de varios MB): «SIN REPARAR» y el fichero sigue exactamente como estaba (comparar su `b3sum` antes y después).

### F3. Disco dañado (`--rescate`)

Con un disco o una memoria USB que dé errores de lectura de verdad (o, en
Linux, un dispositivo `dm-flakey`/`dm-error` sobre un fichero imagen; nunca
sobre un disco con datos):

1. `copyza cp --rescate ORIGEN DESTINO/`: avanza aunque haya errores, no se cuelga más de lo que tarde el núcleo en dar por perdido cada sector, y al final dice cuántos bytes se perdieron y en qué ficheros.
2. `DESTINO/copyza-rescate.mapa` tiene los rangos con `-`; los ficheros sin errores coinciden (`b3sum`) con los de una copia anterior buena.
3. Repetir el rescate sobre el mismo DESTINO: no sobrescribe nada («saltado: el destino ya existe»).
4. Desconectar la memoria a mitad: el rescate termina con errores, sin colgarse, y lo ya escrito en DESTINO sigue ahí.

### F4. Espejo: vista previa, confirmaciones y cuarentena

1. `copyza espejo ORIGEN DESTINO` con algo nuevo, algo cambiado y algo que sobra en DESTINO: muestra el plan, no cambia nada (comparar `ls -laR` antes y después).
2. `--aplicar` sin `--confirmar-borrados`: se niega y no cambia nada. `--aplicar --confirmar-borrados`: lo que sobraba está en `DESTINO/.copyza-cuarentena/<fecha>/` con su ruta, intacto. Moverlo de vuelta deshace.
3. **Disco desmontado**: con ORIGEN en una memoria USB, expulsarla y lanzar `copyza espejo --aplicar --confirmar-borrados --borrado-masivo ORIGEN DESTINO` (el punto de montaje queda vacío o no existe): se niega y DESTINO queda igual.
4. Dejar en ORIGEN solo un tercio de los ficheros: sin `--borrado-masivo` se niega diciendo el porcentaje.
5. **Mayúsculas** (Windows, macOS con APFS normal, o una memoria FAT/exFAT en Linux): `Foto.jpg` en ORIGEN y `foto.jpg` en DESTINO. Tras aplicar, DESTINO tiene `Foto.jpg` con el contenido del origen y `foto.jpg` está en la cuarentena; no se pierde ninguno.
6. **Volumen dentro del destino**: montar una memoria en una carpeta de DESTINO que no esté en ORIGEN (Linux: `mount --bind` o un montaje de verdad). Al aplicar, esa carpeta sale como «no se movió» (otro volumen o punto de montaje ocupado) y su contenido sigue ahí.
7. **Enlaces**: un enlace simbólico (o una unión en Windows: `mklink /J`) en DESTINO que apunta a una carpeta con datos fuera: al aplicar se mueve el enlace a la cuarentena y la carpeta de fuera queda intacta.
8. Destino en FAT32 o exFAT (fechas de 2 en 2 s): tras un `--aplicar`, otro `copyza espejo` dice «Nada que hacer» (no vuelve a copiar todo).

### F5. Copias programadas de verdad

En cada sistema (Linux con systemd, Linux sin systemd o con cron, macOS,
Windows), con una carpeta de prueba como origen y una memoria USB como
destino:

1. `copyza programar añadir --hora HH:MM cp ~/prueba /media/usb/` con la hora de dentro de dos minutos. Comprobar que quedó registrada: `systemctl --user list-timers 'copyza-programada-*'`, `crontab -l`, `launchctl list | grep org.copyza`, o «Programador de tareas» → carpeta Copyza.
2. A la hora: sale la notificación, `copyza programar lista` dice «última: …» y `copyza historial` tiene la copia.
3. **Disco desconectado**: expulsar la memoria (el punto de montaje queda vacío o no existe) y `copyza programar ejecutar ID`: «no está disponible» / «está ahora en el disco del sistema», y no se escribe nada en `/media` ni en el disco del sistema.
4. Equipo apagado a la hora (o suspendido): al encender, se ejecuta una vez (systemd `Persistent=true`, Windows `StartWhenAvailable`; launchd la lanza al despertar; cron no: se dice en fase8 §7.4).
5. Espejo: `copyza programar añadir --hora HH:MM espejo ~/prueba /media/usb/prueba` (sin confirmar) y borrar un fichero del origen: tras ejecutarse, el destino lo conserva y la notificación avisa. Con `--confirmar-borrados`: va a `.copyza-cuarentena`. Vaciar el origen: no se hace nada («masivo»).
6. Desde la ventana: «Nueva copia» → «Programar…» → hora y «Guardar programada»; sale en Ajustes → Copias programadas; «Ejecutar ahora» y «Quitar» (comprobar que desaparece también del programador del sistema).
7. `copyza programar quitar ID` deja el programador del sistema como estaba.

### F6. Copia en el servidor de un NAS

Con un NAS (Samba, Synology, TrueNAS…) montado por SMB 3 y, si se puede,
por NFS 4.2, y un fichero de varios GB en él:

1. `copyza cp --detalle --json NAS/grande.iso NAS/copia.iso | grep estrategia`: motivo `copia_en_servidor`.
2. Mirar el tráfico de red del equipo durante la copia (`nload`, el Monitor de actividad o el Administrador de tareas): casi nada mientras se copia, y luego el tráfico de leer el destino entero para verificar. Con `--verificar=ninguna`, casi nada en total. Comparar el tiempo con `--estrategia flujo`.
3. NFS montado con `vers=4.1`: el motivo no es `copia_en_servidor`.
4. Windows: lo mismo hacia `\\NAS\recurso`; macOS: hacia `/Volumes/recurso` (sin comprobar aún).

Devolver: tiempos, tráfico y las líneas de `estrategia`.

### F7. S3 y R2 de verdad

Con un cubo de pruebas vacío y credenciales que solo puedan escribir en él
(nunca las de una cuenta con datos):

1. R2: `AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=… copyza cp --servidor https://<cuenta>.r2.cloudflarestorage.com --region auto ~/prueba s3://cubo/prueba/`; S3: lo mismo con `--region` y sin `--servidor`.
2. Un fichero de varios GB: cortar la red a mitad y volver a lanzar la misma orden: «… ya estaban de antes» y solo se suben las partes que faltaban. Comprobar en el panel del proveedor que no quedan subidas a medias.
3. `aws s3api head-object --checksum-mode ENABLED` (o el panel): el `ChecksumSHA256` coincide con el que calculó copyza (`--json`, evento `fin`). Si el proveedor no guarda sumas, el resumen lo dice.
4. Lanzar otra vez: nada se sube. Cambiar un fichero: se salta (ya existe) y el código es 5; con `--si-existe reemplazar`, se sube.
5. Buscar el secreto en la salida, en `--json` y en `~/.local/state/copyza/diarios/nube/` (`grep -r`): no aparece.
## 10. Equipos emparejados (Fase 5): pruebas a mano

Lo de [diseno/fase5](../diseno/fase5.md) §11-§13 que no se prueba en un solo portátil: el anuncio mDNS en una red de verdad, el emparejamiento entre dos máquinas, la velocidad por cable y por wifi, y los avisos de seguridad. Hacen falta **dos equipos** (A y B) en la misma red, con `copyza` (y `copyza-app` para C6) en los dos. El cortafuegos tiene que dejar pasar **UDP 47017** (el agente) y **47018** (emparejar) en A, y mDNS (UDP 5353) en los dos.

### C1. Descubrir y emparejar

1. En A: `copyza equipos emparejar --esperar`. Dice el puerto y espera.
2. En B: `copyza equipos emparejar` (sin nada: busca por mDNS al que espera). Si no lo encuentra, `copyza equipos emparejar IP_DE_A`.
3. Los dos enseñan **el mismo código** de 6 cifras y el nombre del otro. Contestar «s» en los dos: «Emparejado con …».
4. `copyza equipos` en cada uno: el otro, con su huella corta. Comparar a ojo las huellas (la de «Este equipo» de A es la que B tiene de A).
5. Repetir el emparejamiento y contestar «n» en uno: los dos dicen que se canceló y `copyza equipos` no cambia (salvo el emparejamiento anterior).

Devolver: si mDNS encontró al otro sin dar la IP, y el sistema y la red (cable, wifi, router).

### C2. Copiar por QUIC y comparar

1. En A: `copyza agent --escuchar --carpeta ~/Recibido` (con la carpeta creada). Dice dónde escucha y qué comparte.
2. En B: `copyza equipos lista --en-linea`: A sale «en línea».
3. En B, con la caché caliente (copiar dos veces y medir la segunda), cronometrar:

   ```sh
   time copyza cp ~/copyza-bench/corpus/pequenos copyza://A/
   time copyza cp --flujos 1 ~/copyza-bench/corpus/pequenos copyza://A/Recibido/f1/
   time copyza cp --compresion no ~/copyza-bench/corpus/grandes/pelicula.mkv copyza://A/
   time rsync -a ~/copyza-bench/corpus/pequenos A:Recibido/rsync/          # si A tiene SSH
   time copyza cp ~/copyza-bench/corpus/pequenos usuario@A:Recibido/ssh/   # ídem
   ```

   Y, si A comparte una carpeta por SMB, la misma copia de `pequenos` con el explorador o `cp` hacia ella (el objetivo es ≥ 10× más rápido que SMB con ficheros pequeños).
4. Modificar un fichero grande en B (añadir texto al principio) y volver a copiarlo con `--si-existe reemplazar`: el resumen dice «no reenviado (ya estaba en la versión anterior)» y casi no viajan datos.
5. Cortar la wifi (o desenchufar el cable) a mitad de una copia grande y volver a lanzar la misma orden: sigue donde se quedó.

Devolver: los tiempos y las líneas de resumen de cada orden.

### C3. Lo que tiene que rechazar

1. En B: `copyza cp ~/x copyza://A/../etc/` y `copyza cp copyza://A/Recibido/../../.ssh ~/robado`: «fuera de la carpeta compartida» (o «carpeta desconocida»), y nada se escribe ni se lee fuera de `~/Recibido`.
2. En A: `copyza equipos olvidar B`. Sin reiniciar el agente, en B: `copyza cp ~/x copyza://A/` → «el otro equipo rechazó la conexión: no está emparejado». El agente lo anota en su salida.
3. Volver a emparejar. En A, mover la identidad a otro sitio (`mv ~/.config/copyza/identidad ~/identidad-a`) y relanzar el agente (crea otra): en B, `copyza cp ~/x copyza://A/` → «la identidad de «A» cambió». Restaurar: parar el agente, `mv ~/identidad-a ~/.config/copyza/identidad`, relanzar.
4. Desde un tercer equipo C (o una cuenta de usuario distinta en B, que tiene otra identidad) con `copyza://A@IP_DE_A/`: «no es un equipo emparejado».

### C4. mDNS que no molesta

1. Con `COPYZA_SIN_MDNS=1` en B, `copyza cp ~/x copyza://A/` usa la última dirección conocida (la recuerda de C2).
2. Con `copyza agent --escuchar --sin-mdns` en A, `copyza equipos lista --en-linea` en B ya no lo ve, y `copyza://A@IP_DE_A/` sigue funcionando.

### C5. Wifi y portátil que se duerme

1. Una copia grande de B (portátil, por wifi) a A. A mitad, suspender B 30 s. Al despertar, la copia sigue (latido cada 5 s) o, si pasó del límite de 30 s, falla con «se cortó» y relanzarla sigue donde se quedó.

### C6. La interfaz

1. En B, abrir Copyza → Ajustes → Equipos: «Este equipo» con su huella y A en la lista, «en línea» si el agente de A está en marcha.
2. Emparejar desde la ventana con un tercer equipo (o volver a emparejar A después de olvidarlo): «Esperar» en uno, «Emparejar» en el otro; el código sale grande en los dos; «Es el mismo» en los dos.
3. «+ Nueva copia»: bajo los favoritos sale «⇄ A»; con el agente de A parado, atenuada. Pulsarla pone `copyza://A/`. Añadir una carpeta y «Copiar»: el panel dice «Copiando a …» y después el resumen. (No sale tarjeta en la cola: está previsto así, fase5 §13.)
4. «Olvidar» en Ajustes → Equipos: desaparece de la lista y de la nueva copia.
5. Con el lector de pantalla: las fichas de los equipos, los botones de emparejar y el código se leen con nombre.

## 11. Optimizador (Fase 6): pruebas a mano

Lo de [diseno/fase6](../diseno/fase6.md) que necesita hardware que la CI no tiene: discos lentos de verdad, una batería y otros sistemas de ficheros. En todas, `--decisiones FICHERO` guarda lo que decidió el bucle con su motivo: devolver esos JSON junto con los tiempos.

### O1. Con y sin optimizar en discos lentos

En un HDD (caso 2) y en un USB (caso 3), copias de al menos un minuto (`mezcla` o `video`), alternando:

```sh
copyza cp --estrategia flujo --decisiones opt-1.json ORIGEN DESTINO/
copyza cp --estrategia flujo --sin-optimizar --decisiones sin-1.json ORIGEN DESTINO/
```

Tres de cada, borrando el destino entre copias. Lo esperado: con optimizar, igual o más rápido que sin; cada palanca que se movió, con `mejora`, o vuelta atrás con `sin_mejora` y, tras dos, `desactivada`.

### O2. Batería

En un portátil, una copia larga enchufado; a mitad, desenchufar; un minuto después, volver a enchufar. En el JSON: `bateria` (hilos a la mitad, con el porcentaje) al desenchufar, ninguna `prueba` mientras dura, y `corriente` (los valores de antes) al enchufar. En Linux, igual con el perfil de energía en «ahorro» (`powerprofilesctl set power-saver`) enchufado.

### O3. Temporal sin nombre en ext4 o XFS

`copyza-bench perfil --origen CORPUS/pequenos --destino DISCO/perfil --max 5000 --hilos 1 --hilos 8` en un ext4 y en un XFS (Linux). Devolver las filas «con nombre…», «sin nombre…» y las de «sincronizar el volumen» de las rondas 4 y 5: en Btrfs no compensa (§12 del diseño); si en ext4 o XFS el camino «sin nombre» en el orden seguro (ronda 5) gana más de un 15 % en dos tandas, se reconsidera.

### O4. Memoria con diez copias en la ventana

`crates/copyza-app/humo/local.sh medir` (ventana compilada en modo release), fase «diez»: PSS con diez copias a la vez, meta < 80 MB. Sin la ventana, `copyza-bench memoria --trabajo /tmp/memoria --tareas 10` da lo del motor solo.
