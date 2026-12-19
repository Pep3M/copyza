# Estado del arte: por qué copiar no ha dado un salto y dónde están los avances

Investigación del 2026-12-19.

## Tesis

El algoritmo de copia ya es óptimo: hay que leer N bytes y escribir N bytes, O(n). El tiempo lo imponen:

1. El **ancho de banda del medio más lento** (disco, bus, red).
2. El **límite de Shannon**: no se pueden enviar menos bits que la entropía de los datos.

Las copias lentas suelen deberse a otras cosas: la latencia por fichero (muchos pequeños), copiar en un solo hilo, pasar por CPU y RAM sin necesidad, y la caché o el antivirus.

Los saltos reales han venido de **no copiar**.

## Técnicas que evitan mover bytes

| Idea | Cómo | Dónde existe |
|---|---|---|
| Reflink / CoW | La copia es un puntero a los mismos bloques | `cp --reflink` (Btrfs, XFS, ZFS), APFS `clonefile`, ReFS block cloning |
| Copy offload | El disco o servidor copia internamente | SMB/NFS server-side copy, S3 `CopyObject`, NVMe Simple Copy |
| Delta sync | Solo se envían los trozos cambiados | rsync, ParaSync (FAST '26) |
| Direccionamiento por contenido | Si el destino ya tiene el hash de un trozo, no se envía | Git, restic, borg, IPFS, XET |
| Mover cómputo | Procesar donde está el dato | Computational storage, WIO (2026) |

## Lo más reciente (2025-2026)

- **Copy offload en Linux**: parches de abril-mayo de 2026 para que `copy_file_range()` use el comando Copy de NVMe. Se viene intentando desde 2021 (Samsung, hasta la v20). Al cierre de esta investigación no estaba confirmado que estuviera en mainline. [LWN](https://lwn.net/Articles/1069674/) · [linux-nvme](https://lists.infradead.org/pipermail/linux-nvme/2026-May/063186.html) · [SNIA SDC21](https://snia.org/sites/default/files/2025-05/SNIA-SDC21-Joshi-SelvaKumarS-Towards-Copy-Offload-in-Linux-NVMe.pdf)
- **Chunking vectorizado**: [VectorCDC (ACM TOS 2026)](https://cs.uwaterloo.ca/~alkiswan/papers/VectorCDC_TOS_2026.pdf) y [Vectorized SeqCDC (TPDS 2026)](https://cs.uwaterloo.ca/~alkiswan/papers/Vectorized_SeqCDC_TPDS_2026.pdf): chunking por contenido unas 10 veces más rápido con SIMD.
- **ParaSync** ([FAST '26](https://www.usenix.org/node/315978)): sincronización basada en CDC con paralelismo de grano fino.
- **XET** ([draft-denis-xet-05, IETF](https://www.ietf.org/ietf-ftp/internet-drafts/draft-denis-xet-05.txt)): protocolo de transferencia por contenido (Hugging Face).
- **End-to-end data movement** ([arXiv 2512.15028](https://arxiv.org/html/2512.15028v4)): el cuello de botella suele ser el almacenamiento y la configuración del host, no la red.
- **WIO** ([arXiv 2604.02442](https://arxiv.org/abs/2604.02442)): computational storage sobre SSD CXL.
- **ReFS block cloning en Windows cliente**: copias nativas instantáneas en Dev Drive (Windows 11, Moment 5 / 24H2). [Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/FileIO/block-cloning) · [Engineering@Microsoft](https://devblogs.microsoft.com/engineering-at-microsoft/copy-on-write-performance-and-debugging/)
- **Windows IoRing**: equivalente a io_uring en Windows 11. Las lecturas existen desde 21H2; escritura y flush llegaron en versiones posteriores. Solo cubre ficheros. [ioringapi](https://learn.microsoft.com/en-us/windows/win32/api/ioringapi/) · [windows-internals](https://windows-internals.com/one-year-to-i-o-ring-what-changed/)
- **compio** ([docs.rs](https://docs.rs/crate/compio/latest)): runtime Rust de completado con io_uring (Linux), IOCP (Windows) y polling en el resto. Candidato para el motor de E/S.

## Ideas especulativas (para más adelante o descartadas)

1. **Inventario global por contenido**: la mayoría de las copias serían "¿qué hashes faltan?". El problema es la privacidad: la deduplicación entre usuarios revela que alguien más tiene ese fichero.
2. **Fountain codes (RaptorQ)**: se recibe de muchas fuentes en cualquier orden y sin retransmisiones.
3. **Compresión con modelo compartido** (LLM o códec neuronal): solo se envía "la sorpresa". Útil en enlaces muy caros (satélite, 4G).
4. **Cuántica: descartado**. El teorema de no clonación y la cota de Holevo lo impiden; la teleportación necesita un canal clásico.
