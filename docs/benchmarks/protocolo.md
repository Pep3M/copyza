# Protocolo para medir en tus máquinas

Medidas de la Fase 2 que no se pueden hacer en el portátil de desarrollo (no tiene HDD, USB, un segundo disco, Windows ni macOS) ni en la CI (máquinas virtuales con discos compartidos). Es el §4.3 de [diseno/fase2](../diseno/fase2.md); los resultados se publican en [benchmarks.md](../benchmarks.md).

Cada caso dice qué preparar, qué ejecutar, cuánto tarda y qué devolver. Se pueden hacer por separado y en cualquier orden. Lo que más falta, por orden: **6** (línea base de Windows y macOS), **4** (Windows NVMe), **2** (HDD) y **3** (USB).

| Caso | Máquina | Qué mide | Tiempo aproximado |
|---|---|---|---|
| [1](#1-ssd-o-nvme-hacia-otro-disco) | Cualquiera con dos discos | Fichero grande ≥ 95 % del límite del disco | 30-45 min |
| [2](#2-disco-duro-hdd) | Cualquiera con un HDD | Orden físico (≥ 1,5× en `pequenos`) y ≥ 2× TeraCopy o rsync | 1,5-3 h |
| [3](#3-usb) | Cualquiera con una memoria USB o un SSD externo | Aviso de caída de velocidad | 30-60 min por dispositivo |
| [4](#4-windows-nvme-ficheros-pequeños) | Windows con NVMe | 100 000 pequeños ≥ 1,5× Robocopy `/MT` y FastCopy | 30-45 min |
| [5](#5-modo-discreto) | Cualquiera con un HDD | Otro programa conserva ≥ 70 % de su velocidad | 20 min |
| [6](#6-línea-base-de-la-fase-0-windows-y-macos) | Windows y macOS | Línea base con Robocopy, FastCopy, TeraCopy, Explorador y Finder | 1-2 h por máquina |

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
