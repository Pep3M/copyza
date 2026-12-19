# Spike de E/S (Fase 0)

Compara backends de copia de un árbol con la misma semántica (crear carpetas, copiar el contenido real sin clonar, cerrar) y BLAKE3 opcional en la misma lectura. Informe y conclusiones: [docs/investigacion/06-spike-io.md](../../docs/investigacion/06-spike-io.md).

Proyecto de Cargo independiente: `spikes/` está excluido del workspace. Solo Linux.

| Backend | Qué es |
|---|---|
| `sync` | Un hilo, `std::fs` con `read`/`write` |
| `pool` | `--threads N` hilos con llamadas bloqueantes; `--direct` usa O_DIRECT y buffers alineados en ficheros ≥ 1 MiB |
| `compio` | compio 0.19.2: `--threads N` runtimes (uno por hilo) con `--qd M` tareas cada uno |
| `uring` | `io-uring` 0.7.17 propio: `--threads N` anillos, `--qd M` ficheros en vuelo por anillo; cadena enlazada openat→read→close→openat→write→close para ficheros ≤ `--small-max`, dos buffers en vuelo para los grandes; `--iowq K` limita los hilos io-wq del núcleo |
| `clone` | `ioctl(FICLONE)` con el pool; solo para dar la cifra del clonado |

```sh
CARGO_BUILD_JOBS=4 cargo build --release
B=target/release/spike-io
$B evict  --src ~/copyza-bench/corpus/pequenos            # fadvise(DONTNEED) del origen
$B copy   --backend uring --threads 4 --qd 32 --hash \
          --src ~/copyza-bench/corpus/pequenos --dst /ruta/destino   # JSON por la salida
$B verify --src ~/copyza-bench/corpus/pequenos --dst /ruta/destino --hash
```

`copy` incluye en el tiempo el escaneo, las carpetas, la copia y `sync()` (`--no-sync` lo quita). Otras opciones: `--chunk` (1 MiB), `--intercalar` (reparte el orden entre carpetas), `--solo-lectura` y `--solo-crear` (solo `pool`/`sync`, para separar costes).

Tandas completas: `python3 medir.py --corpus DIR --destino DIR --salida res.jsonl --plan planes/btrfs.txt --reps 3`, y `resumen.py res.jsonl` para la tabla. Los resultados de la tanda del informe están en `resultados/`.
