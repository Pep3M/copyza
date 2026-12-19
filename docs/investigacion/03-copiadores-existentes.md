# Copiadores existentes: qué hace bien cada uno

Ninguno tiene un algoritmo milagroso. Con un fichero grande de SSD a SSD todos llegan al límite del disco. Las diferencias están en organizar el trabajo, no estorbar y garantizar el resultado.

## Explorador de Windows (`CopyFileEx`)

- **Bien**: buffers grandes, E/S sin caché para ficheros enormes, ODX / server-side copy en SMB 3, block cloning en ReFS (Windows 11 Moment 5 / 24H2).
- **Mal**: varias copias al mismo disco van en paralelo (en HDD, el cabezal salta entre ellas), un hilo por fichero con miles de pequeños, Defender escanea cada fichero creado, se para en cada error y no verifica.

## TeraCopy

- Cola (encadena en vez de paralelizar en el mismo disco), verificación con hash (CRC32, MD5, SHA-256…), salta errores y da la lista al final, buffers ajustados al disco.
- Puede sustituir la copia del Explorador (Ctrl+C / Ctrl+V abre su diálogo). [codesector](https://www.codesector.com/teracopy)
- En un SSD con un fichero grande apenas mejora la velocidad.
- Tiene versión para Mac; no tiene versión para Linux.

## SuperCopier / Ultracopier

- Cola, pausa, gestión de errores. Sin novedades técnicas. SuperCopier lleva años sin desarrollo activo.

## FastCopy

- `FILE_FLAG_NO_BUFFERING`, lectura y escritura en hilos separados, E/S asíncrona y buffers enormes.
- Verifica releyendo el destino desde el disco.
- Interfaz poco amable.

## Robocopy

- `/MT:16` multihilo (5-10 veces más rápido con ficheros pequeños), `/J` sin caché, `/Z` reanudable, gestión exhaustiva de ACL y atributos.
- Interfaz de línea de órdenes y salida críptica.

## Linux / macOS

- `cp`: reflink por defecto desde coreutils 9 (`--reflink=auto`) y `copy_file_range`.
- `rsync`: delta, `-c` checksum, `--skip-compress`; un solo hilo.
- Herramientas Rust: **fcp** (paralelo), **xcp** (reflink + paralelo), **rclone** (red y nube), **msrsync** y **parsyncfp** (rsync en paralelo).
- macOS: `cp -c` usa `clonefile` en APFS; Finder también clona.

## Cuándo importa el programa

| Escenario | ¿Importa? | Qué gana |
|---|---|---|
| Un fichero grande SSD→SSD | Casi nada | Todos al límite |
| Miles de ficheros pequeños | Mucho | Paralelismo / E/S en lote |
| Varias copias al mismo HDD | Mucho | Cola por disco físico |
| Origen y destino en el mismo HDD | Bastante | Bloques grandes, menos saltos |
| NAS → mismo NAS | Mucho | Server-side copy |
| Garantía de integridad | Mucho | Verificación real |
| Mismo volumen CoW | Total | Clonado instantáneo |

## El hueco que deja el mercado

Nadie junta todo esto: detección del hardware, cola por disco físico, paralelismo adaptativo, orden físico en HDD, hash en una sola lectura, verificación sin caché, diario reanudable, deduplicación, red con compresión adaptativa, multiplataforma real (Linux incluido) y una interfaz moderna.
