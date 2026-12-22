#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Arranque de copyza-app en cualquier sistema (protocolo, docs/benchmarks/protocolo.md §7).

Uso:  python3 arranque.py RUTA/copyza-app [--repeticiones 10] [--frio]

Lanza `copyza-app --salir-tras-primer-fotograma` (abre la ventana, la pinta y
sale sola en una fracción de segundo) y mide del lanzamiento al primer
fotograma, que imprime la propia aplicación. Escribe cada muestra y la
mediana. La primera no cuenta (calienta la caché).

--frio: en macOS vacía la caché de disco con `sudo purge` antes de cada
lanzamiento (pide la contraseña una vez: ejecutar `sudo -v` antes). En Windows
no hay forma fiable sin reiniciar: el frío se mide a mano, con el primer
lanzamiento tras reiniciar (`--repeticiones 1`, tres reinicios). En Linux,
mejor medir.py, que hace todo.
"""
import argparse
import statistics
import subprocess
import sys
import time


def una(app, frio):
    if frio and sys.platform == "darwin":
        subprocess.run(["sudo", "-n", "purge"], check=True)
        time.sleep(0.5)
    t0 = time.time_ns()
    p = subprocess.run([app, "--salir-tras-primer-fotograma"], stdout=subprocess.PIPE,
                       stderr=subprocess.PIPE, text=True, timeout=60)
    for linea in p.stdout.splitlines():
        if linea.startswith("PRIMER_FOTOGRAMA "):
            return (int(linea.split()[1]) - t0) / 1e6
    sys.exit(f"copyza-app no imprimió PRIMER_FOTOGRAMA (código {p.returncode}):\n{p.stderr}")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("app")
    ap.add_argument("--repeticiones", type=int, default=10)
    ap.add_argument("--frio", action="store_true")
    args = ap.parse_args()
    if not args.frio or sys.platform == "darwin":
        una(args.app, False)  # calentar: no cuenta
    muestras = []
    for i in range(args.repeticiones):
        t = una(args.app, args.frio)
        muestras.append(t)
        print(f"{i + 1}: {t:.1f} ms", flush=True)
        time.sleep(0.5)
    tipo = "frío" if args.frio else "caliente"
    print(f"Arranque en {tipo}: mediana {statistics.median(muestras):.1f} ms "
          f"(mín. {min(muestras):.1f}, máx. {max(muestras):.1f}, {len(muestras)} muestras)")


if __name__ == "__main__":
    main()
