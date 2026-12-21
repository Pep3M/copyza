# Camino rápido por fichero (Fase 2, paquete E)

Medidas del 2026-12-20 sobre la rama `fase2-e` (rebasada sobre `main` con la sincronización agrupada del paquete A). Diseño en [fase2.md §3.3 y §5.E](../diseno/fase2.md); flujo de la CI en [.github/workflows/camino-por-fichero.yml](../../.github/workflows/camino-por-fichero.yml).

## Resumen

- **El camino de copia de un fichero clonado en Linux hace 9 llamadas al sistema en el backend**: `openat` del origen y del temporal relativos a la carpeta, `statx` del origen al abrir y al terminar, `flistxattr`, `FICLONE`, `futimens` y dos `close`. El `fchmod` solo aparece si el temporal no pudo nacer con el modo del origen.
- **En total, copyza hace 18,3 llamadas por fichero clonado en `pequenos` sobre XFS (17,2 sin `futex` ni `sched_yield`)**, frente a 37-60 antes. `cp -R -p` hace 12. El criterio de ≤ 12 no se cumple: las 8-9 que sobran son del núcleo del motor, no del backend (ver «Lo que queda»). Con `fase2-statx` y `fase2-renombrar` se baja a 11,9 en Btrfs (ver «Renombrar por descriptor de carpeta»).
- **io_uring no entra**: en ext4 y XFS gana como mucho un 4,6 % al pool de hilos en ficheros por segundo, por debajo del 10 % exigido, y en el spike 06 ya perdía en Btrfs y tmpfs.
- **En la máquina de desarrollo (LUKS + Btrfs) no se llega a 20 000 ficheros/s en `pequenos`**: con carga 15-20 de otros agentes, `main` y `fase2-e` quedan en unos 10 000-12 000/s y dentro del ruido el uno del otro. Sin ningún `fsync` (binario de medida) el techo es de unos 13 000/s para los dos: el límite es Btrfs creando y renombrando, no las llamadas al sistema. En la CI (sin carga, imágenes de ext4 y XFS) copyza ya gana a `cp -R -p`: 11 900 frente a 10 800 ficheros/s en XFS y 5 400 frente a 4 300 en ext4.

## Qué cambió

| Antes | Ahora (Linux) |
|---|---|
| Cada llamada resolvía la ruta entera | Caché por hilo de 16 descriptores de carpeta (`O_PATH`), abiertos relativos a su madre sin seguir enlaces; `openat`/`unlinkat` con el último componente |
| Temporal con `lstat` + `O_TRUNC` (truncaba un enlace duro ajeno) | `O_CREAT | O_EXCL | O_NOFOLLOW`; si existe, `unlinkat` y otra vez. Nunca trunca ni sigue un enlace |
| FICLONE y `copy_file_range` abrían por ruta | Sobre el descriptor del temporal ya abierto |
| Metadatos por ruta en el verificador: `lchown`, `lsetxattr`, `chmod`, `utimensat`, `geteuid` por fichero | En el backend sobre los descriptores (`fchown`, `fsetxattr`, `fchmod`, `futimens`) antes del `fsync`; `flistxattr` del origen y nada que escribir si no hay xattrs; `geteuid` una vez por proceso |
| `fchmod` siempre | El temporal nace con el modo del origen si no hay xattrs ni setuid/setgid; se salta el `fchmod` si `modo & !umask` ya es el modo, en Btrfs, XFS, ext4, tmpfs, bcachefs y ZFS y si la carpeta no tiene ACL por defecto (una comprobación por carpeta y hilo) |
| La verificación releía con `atime` | `O_NOATIME` (con reserva si da EPERM): no deshace las fechas puestas |
| Planificador: `lstat` del destino de cada fichero | Sin `lstat` si el fichero va a una carpeta que el propio planificador acaba de crear (el `renameat2(NOREPLACE)` del final sigue protegiendo); los replanificados sí lo hacen |
| Escáner: copiaba las rutas de cada fichero | Las mueve; solo copia las de las carpetas |

La caché se invalida (contador global de generación) cuando el motor renombra algo que no es un temporal a su nombre final o borra una carpeta. Windows y macOS siguen con el camino por ruta.

El escáner ya usaba `getdents64` y `statx` relativo al descriptor de la carpeta: es lo que hace `std::fs::read_dir` + `DirEntry::metadata` en Linux. No hacía falta cambiarlo.

La marca «carpeta nueva» que pedía §5.E se puso en el planificador y no en una marca del escáner: el escáner no sabe si la carpeta de destino existe, quien la crea (o la encuentra) es el planificador.

## Llamadas al sistema por fichero

### CI (ubuntu-latest, imágenes en bucle, `strace -f -c`, escala 0,2)

Por fichero copiado (20 000 en `pequenos`, 7 000 en `codigo`). «copyza-fichero» es `--sincronizacion fichero` (un `fsync` por fichero) y «flujo», `--estrategia flujo` (sin clonar).

| FS | Conjunto | copyza | sin futex ni sched_yield | flujo | fichero | `cp -R -p` |
|---|---|---:|---:|---:|---:|---:|
| XFS | pequenos | 18,3 | 17,2 | 29,1 | 22,3 | 12,0 |
| XFS | codigo | 33,5 | 31,3 | 44,5 | 40,9 | 13,6 |
| ext4 | pequenos | 29,2 | 27,4 | 29,3 | 36,2 | 15,0 |
| ext4 | codigo | 44,7 | 42,1 | 44,7 | 52,0 | 16,6 |

ext4 no clona: va por el flujo, y la verificación relee cada fichero sin caché (`O_DIRECT`, `fstatfs`, `statx` de alineación, dos `pread`). En XFS, `pequenos`:

```text
statx 9,02 · openat 2,00 · close 2,02 · ioctl 1,00 · renameat2 1,00 · utimensat 1,00 · flistxattr 1,00 · sched_yield 0,90 · futex 0,18
```

### Máquina de desarrollo (contador propio con ptrace, 2 000 ficheros clonados en Btrfs)

| | total | sin futex ni sched_yield | statx | sched_yield | futex |
|---|---:|---:|---:|---:|---:|
| `main` (con A) | 59,8 | 26,6 | 13,0 | 26,3 | 6,9 |
| `fase2-e` | 28,5 | 17,9 | 9,0 | 6,3 | 4,3 |

En `main`, además: `chmod`, `llistxattr` y `geteuid` por fichero y 2,5 `openat`.

### Lo que queda (fuera de los ficheros de E)

- ~~**Unos 6 `statx` por fichero de `destino_con_enlace`**~~: resuelto en `fase2-statx` (ver «Comprobaciones de enlaces en el destino»): una comprobación recordada por carpeta, 1 `statx` por fichero en el verificador.
- ~~**`estado` del temporal en el verificador** (1 `statx`)~~: resuelto en `fase2-renombrar` (ver «Renombrar por descriptor de carpeta»): el tamaño lo da el backend.
- **`sched_yield` y `futex`** de los canales de crossbeam entre hilos (girar antes de dormir): de 2 a 26 por fichero según la carga.
- **El temporal más el `rename`**: dos modificaciones de la carpeta por fichero, frente a una de `cp`. En Btrfs, con 8 ejecutores en la misma carpeta, es el coste principal (ver el rendimiento). La palanca siguiente sería `O_TMPFILE` + `linkat` (el enlace falla si el nombre existe, como `NOREPLACE`), pero cambia la reanudación tras un corte y no es de este paquete.

## Comprobaciones de enlaces en el destino (rama `fase2-statx`)

Medidas del 2026-12-20 sobre `origin/main` con el paquete G (55ab1c4) y la rama `fase2-statx` encima.

### De dónde salían los `statx`

Contados por hilo con el contador de ptrace (2 000 ficheros de `pequenos`, Btrfs): de los 9,04 `statx` por fichero, 2 eran del backend (origen al abrir y al terminar), 1 del escáner, 1 del verificador (tamaño del temporal), **2 del ejecutor y 2 del verificador por `destino_con_enlace`** (`pequenos/d000`: dos componentes desde la raíz del destino) y **1 del coordinador**: la limpieza final de temporales listaba cada carpeta del destino con el `lstat` de cada entrada, aunque solo mira los nombres. El planificador ya no comprobaba nada por fichero (las carpetas que prepara van a `carpetas_ok`).

### Qué se hizo y por qué es igual de seguro

- **`CarpetasComprobadas`** (`seguridad.rs`, una por tarea en el `Contexto`): la primera comprobación de una carpeta del destino recorre con `lstat` cada componente desde la base de confianza, como siempre (§6.3 de la Fase 1). Si todos son carpetas de verdad, se guarda la **identidad de la carpeta final** (volumen e inodo). Las siguientes comprobaciones de esa carpeta son **un solo `lstat` de su ruta completa**, que tiene que dar una carpeta con la misma identidad; si no, se olvida y se recorre entera otra vez, que es lo que decide.
  - Por qué basta: lo que protege §6.3 es no escribir, renombrar ni borrar en una carpeta que no sea la de la tarea. El núcleo resuelve la ruta completa siguiendo los enlaces intermedios; si alguien cambia un componente intermedio por un enlace a otra parte, la ruta lleva a otra carpeta (otro inodo) y la identidad no coincide. Si cambia la propia carpeta por un enlace, el `lstat` da un enlace, no una carpeta. El único caso que pasa es que la ruta siga llevando **a la misma carpeta** (alguien la movió y dejó un enlace que apunta a ella): entonces se escribe en la carpeta de la tarea, que es lo que se quería, igual que si el cambio llegase un instante después de la comprobación de antes.
  - Lo que no cambia: la comprobación sigue siendo previa a la operación (la misma ventana entre `lstat` y escritura que había antes; los descriptores `O_NOFOLLOW` de la caché de `rapido.rs` y el `O_EXCL | O_NOFOLLOW` del temporal siguen como estaban). Una carpeta borrada y recreada cuyo inodo se reutilice tendría la misma identidad; para aprovecharlo, el atacante tendría que borrar la carpeta de la tarea y colocar otra con el mismo número de inodo detrás de un enlace, lo que es más difícil que ganar la carrera que ya existía.
  - Con un solo componente bajo la base no se recuerda (recorrer ya cuesta un `lstat`). Se recuerdan hasta 4 096 carpetas; al llenarse se olvidan todas. El planificador, el ejecutor, el verificador y la fase final usan la misma caché a través de `destino_con_enlace`.
  - Se descartó usar solo los descriptores de carpeta de `rapido.rs` como prueba: la caché es por hilo, abre por ruta completa (siguiendo enlaces) cuando la madre no está abierta, y el renombrado final va por ruta. Llevar el renombrado a `renameat2` sobre un descriptor cuya identidad se compruebe al abrirlo quitaría el `lstat` del verificador (y cerraría la carrera), pero cambia la API de `SistemaFicheros` en las tres plataformas: se hizo después, en `fase2-renombrar` (ver «Renombrar por descriptor de carpeta»).
- **El ejecutor comprueba una vez por carpeta y lote** (los lotes van agrupados por carpeta y se escriben justo después), no una por fichero.
- **La limpieza final de temporales usa `listar_nombres`** (método nuevo de `SistemaFicheros`, con una implementación por defecto que llama a `listar`; la nativa es `read_dir` sin metadatos en los tres sistemas).
- No se tocó: el `statx` del tamaño del temporal en el verificador (lo pide la verificación de la Fase 1) ni los del backend.

Tests: unitarios de la caché en `seguridad.rs` (un `lstat` al recordarla; componente intermedio o carpeta final cambiados por un enlace después de recordarla; carpeta cambiada por otra; lo que no existe no se recuerda) y uno de integración, `carpeta_intermedia_cambiada_por_un_enlace_a_mitad_de_copia` en `integridad_trampas.rs`: un sistema de ficheros de prueba cambia una carpeta intermedia ya recordada por un enlace a una carpeta ajena justo antes del renombrado, y nada llega a la ajena. Con la comprobación rápida trucada para dar siempre por buena la carpeta, el test falla. Los de enlaces de la Fase 1 siguen igual y en verde.

### Llamadas al sistema por fichero (contador de ptrace, Btrfs, clonando)

| Conjunto | | total | sin futex ni sched_yield | statx |
|---|---|---:|---:|---:|
| `pequenos` (2 000 ficheros, 2 niveles) | main | 27,98 | 17,93 | 9,04 |
| | fase2-statx | 23,74 | **13,88** | 5,07 |
| `codigo` (35 000 ficheros, hondo) | main | 43,26 | 29,82 | 20,15 |
| | fase2-statx | 27,82 | **15,80** | 6,13 |

Por hilo en `pequenos`: ejecutor 2,03 `statx` (los 2 del backend), verificador 2 (tamaño y la comprobación recordada), escáner 1, coordinador 0,02. En `codigo` ya no crece con la profundidad. **Sigue por encima de 12**: quedan los 2 `statx` del backend, el del tamaño del temporal y el de la comprobación del verificador (ver arriba), además de `futex`/`sched_yield` de los canales.

### Velocidad

copyza-bench (`run --repeticiones 1`), 5 vueltas intercaladas de `main` y `fase2-statx` (orden alterno en cada vuelta), cada copia bajo el `flock` del cerrojo de medidas, LUKS + Btrfs, sin vaciar caché, con `sync` al final. **Carga de 1 minuto entre 6,6 y 21** (otros agentes): las diferencias de menos del 20 % no son significativas.

| Conjunto | Binario | Tiempos (s) | Mediana | Ficheros/s | usr (s) | sys (s) | Carga |
|---|---|---|---:|---:|---:|---:|---|
| pequenos | main | 9,07 · 17,01 · 11,09 · 12,97 · 8,29 | 11,09 | 9 000 | 4,5 | 38,2 | 7,8-13,9 |
| pequenos | fase2-statx | 7,76 · 7,81 · 7,69 · 14,82 · 7,74 | 7,76 | **12 900** | 4,0 | 37,7 | |
| codigo | main | 5,46 · 3,70 · 3,88 · 3,66 · 3,48 | 3,70 | 9 500 | 2,2 | 14,0 | 8,0-11,6 |
| codigo | fase2-statx | 3,48 · 3,66 · 6,08 · 3,80 · 3,56 | 3,66 | 9 600 | 1,8 | 12,8 | |
| mezcla `--verificar=ninguna` | main | 1,41 · 1,67 · 1,60 · 1,07 · 1,54 | 1,54 | 6 500 | 0,4 | 3,1 | 7,8-13,6 |
| mezcla `--verificar=ninguna` | fase2-statx | 1,46 · 1,69 · 1,04 · 1,03 · 3,94 | 1,46 | 6 900 | 0,4 | 2,9 | |
| mezcla `--estrategia flujo --verificar=ninguna` | main | 15,7 · 33,7 · 32,2 · 21,0 · 18,9 | 21,0 | 480 | **4,4** | 16,4 | 6,6-21 |
| mezcla `--estrategia flujo --verificar=ninguna` | fase2-statx | 28,6 · 42,5 · 19,9 · 45,2 · 35,9 | 35,9 | 280 | **1,0** | 15,0 | |

- `pequenos`: la mediana de la rama es la del techo sin `fsync` medido antes (unos 13 000/s); las de `main` están dispersas por la carga. Cuatro de cinco copias de la rama quedan en 7,7-7,8 s; la mejor de `main`, en 8,3 s. **No se llega a 20 000/s**: el límite sigue siendo Btrfs creando y renombrando (ver «Rendimiento»), no las llamadas al sistema.
- `codigo`: igual dentro del ruido en tiempo; menos CPU de sistema (−9 %) y de usuario.
- Sin verificación y por flujo, la huella BLAKE3 ya no se calcula: la CPU de usuario baja de 4,4 a 1,0 s. El tiempo de esa fila lo dominan las escrituras al disco con la máquina cargada (de 16 a 45 s con el mismo binario) y no dice nada de la rama. Con clonado (`--verificar=ninguna` a secas) no se leían datos y no cambia nada.

## Renombrar por descriptor de carpeta (rama `fase2-renombrar`)

Medidas del 2026-12-20 sobre `main` (c07efca) y la rama `fase2-renombrar` encima.

### Qué se hizo

- **`SistemaFicheros::renombrar_en_carpeta(de, a, carpeta, reemplazo)`**: renombra el temporal a su nombre final sobre un descriptor de su carpeta cuya identidad (volumen e inodo) se comprueba al abrirlo y tiene que ser `carpeta`, sin volver a resolver la ruta de la carpeta. Devuelve `Ok(false)` sin tocar nada si no lo puede garantizar (identidad distinta, `de` no es un temporal del motor en la carpeta de `a`, sistema de ficheros sin `RENAME_NOREPLACE`); la implementación por defecto siempre devuelve `Ok(false)` y el verificador hace lo de antes: comprobar la ruta (`destino_con_enlace`) y renombrar por ella.
  - Linux: `renameat2` sobre el descriptor `O_PATH` de la caché por hilo de `rapido.rs`; la identidad del descriptor se calcula una vez (un `statx` con `AT_EMPTY_PATH`) y se guarda con él.
  - macOS: `renameatx_np` (`RENAME_EXCL`) sobre una caché propia por hilo de 16 carpetas abiertas con `O_DIRECTORY | O_NOFOLLOW` (`plataforma/macos/carpetas.rs`), invalidada igual que la de Linux.
  - Windows: la implementación por defecto. Renombrar relativo a un handle de carpeta exige abrir el propio temporal relativo a ella (`NtCreateFile` con `RootDirectory`) y no ahorra llamadas: sigue la comprobación por ruta.
- **`CarpetasComprobadas::recordada`**: la identidad con la que se recuerda una carpeta recorrida entera, sin mirar el sistema. Ahora también se recuerdan las carpetas de un solo componente bajo la base (recorrerlas cuesta lo mismo que comprobarlas recordadas, y el renombrado necesita su identidad).
- **`Hecho::tamano_destino`**: el backend dice el tamaño del temporal y el verificador no hace el `statx` del tamaño. En la copia en el núcleo y en el clonado de macOS y Windows es el que el backend ya medía; en el clonado de Linux es el del origen: `FICLONE` clona el fichero entero o nada, de una vez, sobre un temporal recién creado y vacío (`O_EXCL`), y la firma del origen (tamaño y fecha) es la misma antes y después. En el flujo es `None` y el verificador sigue mirándolo (solo pasa con `--verificar=ninguna`; con verificación se relee entero).

### Por qué es igual de seguro (o más)

Antes, el verificador hacía un `lstat` de la ruta de la carpeta, comparaba la identidad con la recordada y renombraba **por ruta**: entre las dos llamadas alguien podía cambiar un componente por un enlace y el renombrado lo seguía. Ahora el renombrado va sobre un descriptor que es, comprobado, la carpeta que se recorrió entera sin enlaces: un enlace puesto después no se sigue (la carrera desaparece). Si el descriptor no es esa carpeta (se abrió por una ruta que ya llevaba a otra parte), se olvida y se vuelve a la comprobación por ruta, que es la que decide. El único caso que cambia es que la carpeta se haya movido entera a otro sitio: el temporal se renombra dentro de ella, en la carpeta de la tarea, que es lo que la comprobación recordada ya aceptaba (ver «Qué se hizo y por qué es igual de seguro» arriba).

Tests:

- `copyza-io/tests/renombrar_en_carpeta.rs` (binario propio, para que ningún otro test vacíe la caché a mitad): la carpeta se abre con un renombrado, se aparta y en su ruta se pone un enlace a una carpeta ajena con un temporal del mismo nombre; el siguiente renombrado ocurre en la carpeta de verdad y la ajena no cambia. También: otra identidad no renombra, sin reemplazo no pisa, y solo temporales en su carpeta.
- `copyza-core/tests/integridad_renombrado.rs` (binario propio por lo mismo): una copia con un solo verificador; justo antes de renombrar el último fichero de `hondo`, la carpeta se cambia por un enlace a una ajena. El último fichero se renombra sobre el descriptor (`Ok(true)`), los seis acaban en la carpeta de verdad y la ajena no cambia; con `--verificar=ninguna` y con la normal.
- Con el renombrado trucado para ir por ruta, los dos fallan.
- `carpeta_intermedia_cambiada_por_un_enlace_a_mitad_de_copia` (`integridad_trampas.rs`) sigue igual de estricto: su sistema de prueba no sabe renombrar por descriptor (como Windows) y hace el cambio en lo primero que llegue, el `estado` del temporal o el intento de renombrar por descriptor (antes solo en el `estado`, que el verificador ya no hace cuando el backend sabe el tamaño). Con la comprobación por ruta trucada, falla.
- La batería de integridad (`--ignored` del núcleo y `integridad_kill`) y la de la CI de macOS y Windows (`prueba-rama.yml`), en verde.

### Llamadas al sistema por fichero (contador de ptrace, 2 000 ficheros de `pequenos`, Btrfs, clonando)

| | total | sin futex ni sched_yield | statx |
|---|---:|---:|---:|
| `main` | 23,95 | 13,89 | 5,07 |
| `fase2-renombrar` | 21,94 | **11,89** | 3,08 |

Quedan por fichero, sin contar los canales: `statx` ×3 (escáner, y origen al abrir y al terminar en el backend), `openat` ×2, `close` ×2, `ioctl` (`FICLONE`), `flistxattr`, `futimens` y `renameat2`. Cumple el criterio de ≤ 12; `cp -R -p` hace 12.

### Velocidad

`copyza cp corpus/pequenos` (100 000 ficheros) + `sync -f` del destino, 5 vueltas intercaladas de `main` y la rama (orden alterno), cada copia bajo el `flock` del cerrojo de medidas, LUKS + Btrfs, sin vaciar caché. **Carga de 1 minuto entre 8,7 y 112** (en la última vuelta, otros agentes compilando): las diferencias de menos del 20 % no son significativas.

| Binario | Tiempos (s) | Mediana | Ficheros/s | usr (s) | sys (s) |
|---|---|---:|---:|---:|---:|
| main | 14,21 · 7,75 · 8,31 · 8,68 · 41,05 | 8,68 | 11 500 | 4,1-4,4 | 35,1-39,2 |
| fase2-renombrar | 10,01 · 8,06 · 8,13 · 8,00 · 8,49 | 8,13 | **12 300** | 3,3-4,1 | 33,2-38,2 |

Una tanda anterior, cortada a las dos vueltas (carga 6,8-10), dio lo mismo: `main` 9,76 y 8,12 s, la rama 8,42 y 7,91 s.

- La rama es igual o algo más rápida y mucho más estable (cuatro de cinco copias en 8,0-8,5 s), pero **sigue lejos de 20 000/s**: dos llamadas menos por fichero no cambian el techo, que es Btrfs creando, clonando y renombrando en carpetas compartidas por 8 hilos (unos 37 s de CPU de sistema en las dos, igual que antes; ver «Rendimiento»).
- Se integra igualmente: no empeora nada, baja de 12 llamadas por fichero y cierra la carrera entre comprobar la carpeta y renombrar. La palanca siguiente para la velocidad en Btrfs sigue siendo no crear el temporal con nombre (`O_TMPFILE` + `linkat`), con el cambio de reanudación que supone.

## Rendimiento

### Máquina de desarrollo

LUKS + Btrfs (zstd:1), corpus de copyza-bench, destino en el mismo volumen, todo bajo `flock` del cerrojo de medidas. **Carga de 1 minuto de 15 a 20** durante toda la tanda por otros agentes compilando: las diferencias de menos del 20 % no son significativas. Ejecuciones intercaladas, tiempo total del proceso con CPU de usuario y de sistema.

| Conjunto | Binario | Tiempos (s) | Mediana | Ficheros/s | usr (s) | sys (s) |
|---|---|---|---:|---:|---:|---:|
| pequenos | main | 11,66 · 8,03 · 9,69 | 9,69 | 10 300 | 5,2-5,6 | 39,8-42,4 |
| pequenos | fase2-e | 9,43 · 11,92 · 8,34 | 9,43 | 10 600 | 4,3-5,1 | 37,7-41,1 |
| pequenos | fcp | 3,33 | | 30 000 | 1,0 | 15,0 |
| codigo | main | 3,44 · 4,02 · 3,81 | 3,81 | 9 200 | 2,3 | 14,8-15,6 |
| codigo | fase2-e | 3,29 · 5,12 · 3,44 | 3,44 | 10 200 | 2,1-2,5 | 13,6-16,3 |
| codigo | fcp | 1,59 | | 22 000 | 0,45 | 6,1 |

Por hilos (fase2-e, `pequenos`): los 8 ejecutores gastan 14-17 s de sistema y los verificadores 13-15 s; el planificador bajó de 1,1 s a menos de 0,1 s y el escáner de 0,5-1,1 s a 0,3 s.

**Techo sin `fsync`** (binarios de medida que no sincronizan nada, carga 5-9): `pequenos` en 7,6-7,9 s con los dos binarios (unos 13 000/s; sistema 34,5 s antes y 30,9 s después, un 10 % menos) y `codigo` en 3,1-3,4 s. Ni sin `fsync` ni con 4 o 16 hilos se pasa de 13 000/s: el tiempo se va en el núcleo de Btrfs (crear, clonar y renombrar en carpetas compartidas por 8 hilos). fcp llega a 30 000/s porque escribe el nombre final directamente, sin temporal, `rename`, verificación ni `fsync`.

### CI (copyza-bench con la caché vaciada, imágenes de 4 GiB)

| FS | Conjunto | copyza | copyza-fichero | `cp -R -p` |
|---|---|---:|---:|---:|
| XFS | pequenos | 11 877/s | 2 172/s | 10 823/s |
| XFS | codigo | 9 741/s | 4 949/s | 6 025/s |
| ext4 | pequenos | 5 427/s | 4 333/s | 4 321/s |
| ext4 | codigo | 3 462/s | 3 636/s | 3 503/s |

Con E pero todavía sin A (commit 8dd13d2, un `fsync` por fichero), la misma CI daba 1 836/s en ext4 `pequenos` y 1 454/s en `codigo`: casi todo lo ganado en la CI es de la sincronización agrupada.

## io_uring: no entra

Spike de [spikes/io](../../spikes/io/) con el plan [planes/ext4-xfs.txt](../../spikes/io/planes/ext4-xfs.txt) en la CI (3 repeticiones, mediana, copia de datos con BLAKE3, `sync` incluido). Mejor configuración de cada backend:

| FS | Conjunto | pool (mejor) | io_uring (mejor) | Diferencia |
|---|---|---:|---:|---:|
| ext4 | pequenos | 15 753/s (8 hilos) | 15 490/s (4 anillos, 2 io-wq) | −1,7 % |
| ext4 | codigo | 12 455/s (8 hilos) | 12 910/s (4 anillos, 2 io-wq) | +3,7 % |
| XFS | pequenos | 14 458/s (8 hilos) | 14 820/s (2 anillos, 2 io-wq) | +2,5 % |
| XFS | codigo | 9 448/s (8 hilos) | 9 880/s (4 anillos, 2 io-wq) | +4,6 % |

Ninguna llega al 10 %, y el tiempo de CPU de sistema es el mismo o mayor con io_uring. Con el spike 06 (Btrfs y tmpfs, donde el pool ganaba) la decisión es **no añadir la feature `io-uring`**: el coste por fichero está en crear y renombrar entradas, que el núcleo resuelve igual (o en hilos io-wq) con cualquier API. Tampoco IoRing en Windows, por la misma razón y sin medida propia.

## Integridad

- Tests de la Fase 1 de rutas largas y nombres no UTF-8, en verde.
- Batería de integridad (`cargo test -p copyza-core --features pruebas -- --ignored` y `integridad_kill --ignored` de la CLI), en verde.
- Tests nuevos del backend: metadatos sobre el descriptor, origen sin lectura para el dueño, setuid/setgid, enlace duro con el nombre del temporal, muchas carpetas con una renombrada a mitad, y el modo final igual al del origen con o sin `fchmod`. Pasan en tmpfs y en Btrfs.
