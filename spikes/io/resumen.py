#!/usr/bin/env python3
"""Tabla Markdown con la mediana por (conjunto, configuración) de un .jsonl de medir.py."""
import json
import statistics
import sys
from collections import OrderedDict


def es(x, d=0):
    s = f"{x:,.{d}f}".replace(",", " ").replace(".", ",")
    return s


grupos = OrderedDict()
for path in sys.argv[1:]:
    for l in open(path):
        r = json.loads(l)
        grupos.setdefault((r["conjunto"], r["args"]), []).append(r)

print("| Conjunto | Configuración | Mediana (s) | Rango (s) | Ficheros/s | MB/s | usr+sys (s) | CPU sistema | Carga | OK |")
print("|---|---|---:|---:|---:|---:|---:|---:|---:|---|")
for (conj, args), rs in grupos.items():
    ok = [r for r in rs if r.get("ok")]
    if not ok:
        print(f"| {conj} | `{args}` | — | — | — | — | — | — | — | fallo |")
        continue
    ts = sorted(r["t_total"] for r in ok)
    med = statistics.median(ts)
    m = min(ok, key=lambda r: abs(r["t_total"] - med))
    cfg = args.replace("--backend ", "").replace("--threads ", "h=").replace("--qd ", "qd=").replace("--iowq ", "iowq=")
    verif = "sí"
    if any(r.get("verificado_blake3") is False or r.get("digest_ok") is False for r in ok):
        verif = "HASH DISTINTO"
    elif any(r.get("verificado_blake3") for r in ok):
        verif = "sí (BLAKE3)"
    print(
        f"| {conj} | `{cfg}` | {es(med, 2)} | {es(ts[0], 2)}–{es(ts[-1], 2)} | "
        f"{es(m['files'] / med)} | {es(m['bytes'] / 1e6 / med)} | {es(m['cpu_user'], 1)}+{es(m['cpu_sys'], 1)} | "
        f"{es(statistics.median(r['sys_busy_pct'] for r in ok))} % | {es(statistics.median(r['load1'] for r in ok), 1)} | {verif} |"
    )
