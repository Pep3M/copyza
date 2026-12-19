#!/usr/bin/env python3
"""Mide los dos spikes de interfaz (Tauri 2 y Slint) en Linux.

Uso:  python3 spikes/medir.py [--repeticiones 10] [--solo tauri|slint] [--salida fichero.json]

Requiere haber compilado antes los dos binarios en release (ver README.md de cada spike).

Qué mide:
  a) Arranque: desde justo antes de lanzar el proceso hasta el primer fotograma con
     contenido (lo imprime la propia app). 10 veces «en frío» y 10 «en caliente»; mediana.
     «Frío» = antes de cada lanzamiento se expulsan de la caché de páginas (posix_fadvise
     DONTNEED) el binario y todas las bibliotecas y ficheros que mapea el árbol de
     procesos. Sin root no se puede vaciar toda la caché: las páginas que otros procesos
     tienen mapeadas (p. ej. libc, Mesa o GTK si hay otra app GTK abierta) se quedan.
  b) Memoria RSS y PSS (de /proc/<pid>/smaps_rollup) sumando todo el árbol de procesos
     (en Tauri: WebKitWebProcess, WebKitNetworkProcess y WebKitGPUProcess si existe),
     en reposo (en pausa, nivel 1) y durante la animación (nivel 2, eventos a 20 Hz).
  c) CPU del árbol durante 10 s de actualización a 20 Hz (porcentaje de un núcleo),
     y también la del compositor (Hyprland), que hace la composición final.
  d) Fluidez: intervalo entre fotogramas con cambios y latencia evento→pintado
     (la imprime la app al salir).
"""
import argparse
import json
import os
import signal
import statistics
import subprocess
import sys
import time

RAIZ = os.path.dirname(os.path.abspath(__file__))
APPS = {
    "tauri": os.path.join(RAIZ, "gui-tauri/target/release/spike-gui-tauri"),
    "slint": os.path.join(RAIZ, "gui-slint/target/release/spike-gui-slint"),
}
TICKS = os.sysconf("SC_CLK_TCK")
PAGINA = os.sysconf("SC_PAGE_SIZE")


def descendientes(pid):
    """pid y todos sus descendientes (recorriendo /proc)."""
    hijos = {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            with open(f"/proc/{d}/stat") as f:
                campos = f.read().rsplit(")", 1)[1].split()
            hijos.setdefault(int(campos[1]), []).append(int(d))
        except (FileNotFoundError, ProcessLookupError, IndexError):
            pass
    res, pila = [], [pid]
    while pila:
        p = pila.pop()
        res.append(p)
        pila.extend(hijos.get(p, []))
    return res


def nombre(pid):
    try:
        with open(f"/proc/{pid}/comm") as f:
            return f.read().strip()
    except FileNotFoundError:
        return "?"


def memoria(pid):
    """Suma RSS y PSS (KiB) del árbol, con el desglose por proceso."""
    total = {"rss": 0, "pss": 0}
    detalle = []
    for p in descendientes(pid):
        try:
            with open(f"/proc/{p}/smaps_rollup") as f:
                datos = {}
                for linea in f:
                    partes = linea.split()
                    if len(partes) >= 2 and partes[0].endswith(":"):
                        datos[partes[0][:-1]] = int(partes[1])
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        total["rss"] += datos.get("Rss", 0)
        total["pss"] += datos.get("Pss", 0)
        detalle.append((nombre(p), datos.get("Rss", 0), datos.get("Pss", 0)))
    return total, detalle


def ticks_cpu(pids):
    t = 0
    for p in pids:
        try:
            with open(f"/proc/{p}/stat") as f:
                campos = f.read().rsplit(")", 1)[1].split()
            t += int(campos[11]) + int(campos[12])  # utime + stime
        except (FileNotFoundError, ProcessLookupError):
            pass
    return t


def pid_hyprland():
    try:
        return int(subprocess.check_output(["pgrep", "-x", "Hyprland"]).split()[0])
    except Exception:
        return None


def ficheros_mapeados(pid):
    rutas = set()
    for p in descendientes(pid):
        try:
            with open(f"/proc/{p}/maps") as f:
                for linea in f:
                    partes = linea.split(None, 5)
                    if len(partes) == 6 and partes[5].startswith("/"):
                        rutas.add(partes[5].strip().removesuffix(" (deleted)"))
        except (FileNotFoundError, PermissionError):
            pass
    return rutas


def expulsar_cache(rutas):
    for r in rutas:
        try:
            fd = os.open(r, os.O_RDONLY)
        except OSError:
            continue
        try:
            os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        finally:
            os.close(fd)


EXTRA = {}


def lanzar(app, entorno):
    env = dict(os.environ, **EXTRA, **entorno)
    t0 = time.time_ns()
    proc = subprocess.Popen([APPS[app]], env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, text=True, start_new_session=True)
    return proc, t0


def terminar(proc):
    """Cierra el proceso y todo su grupo (no deja procesos de WebKit colgando)."""
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(proc.pid, sig)
        except ProcessLookupError:
            break
        time.sleep(0.3)
    proc.wait()


def leer_hasta(proc, clave, limite=15.0):
    """Lee la salida hasta una línea que empiece por `clave`; devuelve todas las marcas."""
    marcas = {}
    fin = time.time() + limite
    while time.time() < fin:
        linea = proc.stdout.readline()
        if not linea:
            break
        partes = linea.strip().split(" ", 1)
        if len(partes) == 2:
            marcas[partes[0]] = partes[1]
        if linea.startswith(clave):
            return marcas
    raise RuntimeError(f"no llegó {clave}: {marcas}")


def medir_arranque(app, n, frio, rutas_frio):
    tiempos, en_main = [], []
    for _ in range(n):
        if frio:
            expulsar_cache(rutas_frio)
            time.sleep(0.3)
        proc, t0 = lanzar(app, {"SPIKE_SALIR_TRAS_FOTOGRAMA": "1", "SPIKE_PAUSADO": "1"})
        try:
            m = leer_hasta(proc, "PRIMER_FOTOGRAMA ")
        finally:
            terminar(proc)
        tiempos.append((int(m["PRIMER_FOTOGRAMA"]) - t0) / 1e6)
        en_main.append((int(m["INICIO_MAIN"]) - t0) / 1e6)
        time.sleep(0.5)
    return {"mediana_ms": statistics.median(tiempos), "min_ms": min(tiempos),
            "max_ms": max(tiempos), "hasta_main_mediana_ms": statistics.median(en_main),
            "muestras_ms": [round(t, 1) for t in tiempos]}


def medir_sesion(app, entorno, espera, ventana_cpu, rutas=None):
    """Lanza, espera `espera` s, mide CPU durante `ventana_cpu` s y la memoria al final."""
    duracion_ms = int((espera + ventana_cpu + 1.0) * 1000)
    proc, _ = lanzar(app, dict(entorno, SPIKE_SALIR_TRAS_MS=str(duracion_ms)))
    hypr = pid_hyprland()
    try:
        leer_hasta(proc, "PRIMER_FOTOGRAMA ")
        time.sleep(espera)
        pids = descendientes(proc.pid)
        c0, h0, t0 = ticks_cpu(pids), ticks_cpu([hypr]) if hypr else 0, time.monotonic()
        time.sleep(ventana_cpu)
        pids = descendientes(proc.pid)
        c1, h1, t1 = ticks_cpu(pids), ticks_cpu([hypr]) if hypr else 0, time.monotonic()
        mem, desglose = memoria(proc.pid)
        if rutas is not None:
            rutas |= ficheros_mapeados(proc.pid)
        fluidez = None
        try:
            fluidez = leer_hasta(proc, "FLUIDEZ ", limite=10).get("FLUIDEZ")
        except RuntimeError:
            pass
    finally:
        terminar(proc)
    seg = t1 - t0
    return {
        "cpu_pct": 100.0 * (c1 - c0) / TICKS / seg,
        "cpu_compositor_pct": 100.0 * (h1 - h0) / TICKS / seg if hypr else None,
        "rss_mib": mem["rss"] / 1024, "pss_mib": mem["pss"] / 1024,
        "procesos": [(n, round(r / 1024, 1), round(p / 1024, 1)) for n, r, p in desglose],
        "fluidez": fluidez,
    }


def mediana_sesiones(sesiones):
    claves = ["cpu_pct", "cpu_compositor_pct", "rss_mib", "pss_mib"]
    res = {k: statistics.median([s[k] for s in sesiones if s[k] is not None])
           for k in claves if any(s[k] is not None for s in sesiones)}
    res["procesos"] = sesiones[len(sesiones) // 2]["procesos"]
    res["fluidez"] = [s["fluidez"] for s in sesiones]
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repeticiones", type=int, default=10)
    ap.add_argument("--sesiones", type=int, default=3)
    ap.add_argument("--solo", choices=list(APPS))
    ap.add_argument("--salida")
    ap.add_argument("--extra", action="append", default=[],
                    help="variable de entorno extra para la app, p. ej. SLINT_BACKEND=winit-software")
    args = ap.parse_args()

    EXTRA.update(dict(e.split("=", 1) for e in args.extra))
    h = pid_hyprland()
    if h:
        c0 = ticks_cpu([h]); time.sleep(5); c1 = ticks_cpu([h])
        print(f"compositor sin la app: {100.0 * (c1 - c0) / TICKS / 5:.1f} % de un núcleo", flush=True)
    resultados = {}
    for app in ([args.solo] if args.solo else list(APPS)):
        if not os.path.exists(APPS[app]):
            sys.exit(f"falta {APPS[app]}: compílalo antes en release")
        print(f"== {app}", flush=True)
        rutas = {APPS[app]}
        # Sesiones primero: además de medir, recogen los ficheros mapeados para el frío.
        reposo = [medir_sesion(app, {"SPIKE_PAUSADO": "1"}, 3, 5, rutas)
                  for _ in range(args.sesiones)]
        anim = [medir_sesion(app, {"SPIKE_DETALLE": "1"}, 3, 10, rutas)
                for _ in range(args.sesiones)]
        r = {"reposo": mediana_sesiones(reposo), "animacion": mediana_sesiones(anim)}
        print(json.dumps(r, ensure_ascii=False, indent=1), flush=True)
        r["arranque_caliente"] = medir_arranque(app, args.repeticiones, False, rutas)
        print("caliente", r["arranque_caliente"], flush=True)
        r["arranque_frio"] = medir_arranque(app, args.repeticiones, True, rutas)
        print("frío", r["arranque_frio"], flush=True)
        r["ficheros_expulsados_en_frio"] = len(rutas)
        resultados[app] = r

    if args.salida:
        with open(args.salida, "w") as f:
            json.dump(resultados, f, ensure_ascii=False, indent=1)


if __name__ == "__main__":
    main()
