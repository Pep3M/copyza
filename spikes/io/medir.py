#!/usr/bin/env python3
"""Lanza las medidas del spike de E/S y guarda una línea JSON por copia.

Cada medida: borra el destino, sync, expulsa la caché del origen con
posix_fadvise(DONTNEED), copia (el binario incluye sync en su tiempo),
comprueba entradas y tamaños, y la primera vez de cada (backend,
conjunto) con --hash compara además el contenido con BLAKE3.

Uso: medir.py --corpus DIR --destino DIR --salida res.jsonl --plan PLAN [--reps 3]
PLAN es un fichero con una configuración por línea: «conjunto | argumentos»,
p. ej. «pequenos | --backend pool --threads 8 --hash».
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import time

BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "target/release/spike-io")


def sh(args, check=True):
    r = subprocess.run(args, capture_output=True, text=True)
    if check and r.returncode != 0:
        raise RuntimeError(f"{args}: {r.stderr[-2000:]}")
    return r


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", required=True)
    ap.add_argument("--destino", required=True)
    ap.add_argument("--salida", required=True)
    ap.add_argument("--plan", required=True)
    ap.add_argument("--reps", type=int, default=3)
    a = ap.parse_args()

    plan = []
    for l in open(a.plan):
        l = l.strip()
        if not l or l.startswith("#"):
            continue
        conj, args = [x.strip() for x in l.split("|", 1)]
        plan.append((conj, args.split()))

    ref = {}  # huella de referencia del origen por conjunto
    verificados = set()
    for conj, args in plan:
        src = os.path.join(a.corpus, conj)
        for rep in range(a.reps):
            if os.path.exists(a.destino):
                shutil.rmtree(a.destino)
            os.sync()
            sh([BIN, "evict", "--src", src])
            load = open("/proc/loadavg").read().split()[0]
            r = sh([BIN, "copy", "--src", src, "--dst", a.destino] + args, check=False)
            if r.returncode != 0:
                print(f"FALLO {conj} {args}: {r.stderr[-500:]}", file=sys.stderr)
                rec = {"conjunto": conj, "args": " ".join(args), "rep": rep, "ok": False}
            else:
                rec = json.loads(r.stdout)
                rec.update({"conjunto": conj, "args": " ".join(args), "rep": rep, "load1": float(load)})
                clave = (conj, rec["backend"], rec.get("direct"))
                hashear = rec["hash"] and clave not in verificados
                v = sh([BIN, "verify", "--src", src, "--dst", a.destino] + (["--hash"] if hashear else []), check=False)
                vj = json.loads(v.stdout) if v.stdout.strip() else {"ok": False}
                rec["ok"] = vj["ok"]
                if hashear and vj["ok"]:
                    verificados.add(clave)
                    ref[conj] = vj["digest_src"]
                    rec["verificado_blake3"] = vj["digest_src"] == vj["digest_dst"]
                if rec["hash"] and conj in ref:
                    rec["digest_ok"] = rec["digest"] == ref[conj]
            with open(a.salida, "a") as f:
                f.write(json.dumps(rec) + "\n")
            print(
                f"{time.strftime('%H:%M:%S')} {conj:9} {' '.join(args):55} rep{rep} "
                f"ok={rec.get('ok')} t={rec.get('t_total', 0):.2f}s f/s={rec.get('files_per_s', 0):.0f} "
                f"MB/s={rec.get('mb_per_s', 0):.0f} cpu={rec.get('cpu_pct', 0):.0f}% load={load}",
                flush=True,
            )
    if os.path.exists(a.destino):
        shutil.rmtree(a.destino)


if __name__ == "__main__":
    main()
