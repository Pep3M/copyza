# Comparativas

Cómo se mide Copyza frente a otros copiadores y con qué resultados. Las cifras solo valen si se pueden repetir: el corpus es determinista y cada resultado guarda la máquina, el sistema y las opciones con que se midió.

## Corpus

`copyza-bench corpus` genera cinco conjuntos. Con la misma semilla y escala, los bytes son idénticos en Linux, macOS y Windows (solo usa aritmética entera e IEEE básica). El test `huella_estable_entre_sistemas` lo comprueba en la CI de las tres plataformas.

| Conjunto | A escala 1 | Qué mide |
|---|---|---|
| `grandes` | 3 ficheros, 4 GiB (imagen de disco, vídeo y registro de texto) | Límite secuencial del disco |
| `pequenos` | 100 000 ficheros de 0,5 a 16 KiB en 100 carpetas | Coste por fichero: metadatos, apertura y cierre |
| `mezcla` | 10 000 ficheros de 0 B a 256 MiB, nombres Unicode, un nombre de 254 bytes, una ruta de más de 260 caracteres y 50 carpetas vacías | Caso doméstico real y casos límite |
| `video` | 30 clips de 50 a 400 MiB, incompresibles | Carpeta de cámara o móvil |
| `codigo` | 30 000 ficheros de texto en un árbol de profundidad 2 a 8 y 5 000 objetos de `.git` | Proyectos y `node_modules` |

Compresibilidad con zstd -3: texto 3,7×, binario 2,0×, vídeo 1,0× y árbol de código 3,1×. Sirve para la Fase 5, cuando se decida cuándo comprimir.

## Método

- El destino no existe antes de cada copia; la herramienta lo crea.
- **El tiempo incluye `sync`** (Linux y macOS): sin él, quien deja los datos en la caché parece más rápido de lo que es. Se puede desactivar con `--sin-sync`.
- **Caché fría** con `--vaciar-cache`: antes de cada copia se vacía la caché de páginas (`drop_caches` en Linux, `purge` en macOS) para que el origen se lea del disco. Necesita sudo sin contraseña. En Windows no hay equivalente fiable: se mide con caché caliente o reiniciando entre tandas.
- Tras cada copia se comprueba que el destino tenga las mismas entradas, carpetas vacías incluidas, y los mismos tamaños. Con `--verificar`, además se compara el contenido con BLAKE3. Una copia incompleta cuenta como fallo, no como tiempo.
- Se repite cada medida (3 veces por defecto) y se publica la mediana.
- **Btrfs y XFS**: el `cp` de coreutils ≥ 9 clona por defecto y casi no tarda nada. Por eso se miden aparte `cp` (con clonado) y `cp-sin-clonar` (`--reflink=never`).
- Origen y destino deberían estar en el disco que se quiere medir. Para medir copias entre discos, el corpus va en uno y `--destino` en el otro.

## Uso

```sh
cargo build --profile bench-release -p copyza-bench
B=target/bench-release/copyza-bench

$B herramientas                                   # qué copiadores hay instalados
$B corpus --dir ~/copyza-corpus                   # ~15 GiB; --escala 0.1 para una prueba rápida
$B run --corpus ~/copyza-corpus --destino ~/copyza-destino \
       --vaciar-cache --verificar --maquina "NVMe Crucial P3, Btrfs, Linux"
```

El resumen sale en Markdown por la salida estándar y el detalle, en JSON, en `bench-results/`.

El catálogo de copiadores está en [crates/copyza-bench/herramientas.toml](../crates/copyza-bench/herramientas.toml). Los marcados como `manual` (Explorador, Finder y TeraCopy) no se pueden cronometrar bien desde fuera: se miden con `--herramienta <nombre>` cuando lo permiten, o a mano, con cronómetro y tres repeticiones.

## Línea base (Fase 0)

Pendiente de medir en cada máquina:

| Máquina | Sistema | Herramientas |
|---|---|---|
| Portátil de desarrollo (NVMe Crucial P3, Btrfs) | Linux | cp, cp-sin-clonar, rsync, xcp, fcp |
| — | Windows | Robocopy, Robocopy /MT, FastCopy, TeraCopy, Explorador |
| — | macOS | cp, rsync, ditto, Finder |
