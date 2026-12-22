#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Mide copyza-app en Linux con las metas de la interfaz (fase3 §1 y §7.L).

Adaptado de spikes/medir.py. Uso (desde la raíz del repo, con el binario ya
compilado en release: cargo build --release -p copyza-app -p copyza-cli):

    flock ~/copyza-bench/.cerrojo python3 crates/copyza-app/medir/medir.py \
        [--fases arranque,reposo,copia,oculta,diez,cien,respuesta] \
        [--escritorio-real] [--salida resultado.json]
    flock ~/copyza-bench/.cerrojo python3 crates/copyza-app/medir/medir.py \
        --fases velocidad --corpus ~/copyza-bench/corpus --destino ~/copyza-destino

Dónde corre la ventana: en un **sway sin pantalla** (WLR_BACKENDS=headless,
renderizador pixman), con su propio XDG_RUNTIME_DIR, su propio bus de sesión
(dbus-daemon aparte, con la bandeja y las notificaciones falsas de
humo/bandeja_falsa.py) y carpetas de ajustes, diarios e historial temporales.
Así ninguna ventana roba el foco, nada sale en la bandeja ni en las
notificaciones del escritorio y no se toca el historial del usuario. La
aplicación usa su renderizador por defecto (software), que pinta igual en un
compositor que en otro; lo que cambia es el compositor (sus idas y vueltas al
crear la ventana), por eso `--escritorio-real` repite el arranque en caliente
en el escritorio de verdad (10 ventanas que se cierran solas en ~0,1 s).

Qué mide (cada fase, en sesiones que salen solas en menos de ~30 s):

  arranque   Del exec al primer fotograma (`--salir-tras-primer-fotograma`),
             10 en caliente y 10 en frío; mediana. «Frío» = antes de cada
             lanzamiento se expulsan de la caché de páginas el binario y las
             bibliotecas que mapea (posix_fadvise DONTNEED; sin root no se puede
             más, como en el spike).
  reposo     PSS y CPU (proceso e hilo de la interfaz) con la ventana abierta y
             sin copias; 3 sesiones.
  copia      Una copia limitada a 5 MB/s con el nivel 1 y con el nivel 2 (el
             gráfico): CPU del hilo de la interfaz y del puente durante 10 s, PSS
             y fluidez (duración de los fotogramas, latencia entrega → fotograma,
             intervalo entre fotogramas con cambios); 3 sesiones de cada.
  oculta     La misma copia con la ventana cerrada (oculta en la bandeja falsa):
             CPU durante 10 s.
  diez       10 copias a la vez (mandadas por la instancia única): PSS y CPU.
  cien       PSS en reposo antes y después de 100 copias pequeñas seguidas,
             dejando abiertas sus tarjetas y cerrando cada una al terminar.
  motor      La copia de «copia» con la CLI (`copyza cp --limite`): PSS y CPU,
             para separar la memoria del motor de la de la interfaz.
  respuesta  Pausar, reanudar y cancelar todas (los callbacks de los botones):
             cuánto tardan en verse y en pintarse, y en terminar la cancelación.
  velocidad  La misma copia desde la GUI y desde la CLI con copyza-bench
             (5 repeticiones intercaladas de `pequenos` y `grandes`).
"""
import argparse
import glob
import json
import os
import queue
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time

AQUI = os.path.dirname(os.path.abspath(__file__))
RAIZ = os.path.abspath(os.path.join(AQUI, "../../.."))
TICKS = os.sysconf("SC_CLK_TCK")
LIMITE = 5_000_000  # bytes/s: una copia que dura lo que dura la sesión


# ---------------------------------------------------------------------------
# /proc
# ---------------------------------------------------------------------------

def pss_mib(pid):
    try:
        with open(f"/proc/{pid}/smaps_rollup") as f:
            for linea in f:
                if linea.startswith("Pss:"):
                    return int(linea.split()[1]) / 1024
    except (FileNotFoundError, ProcessLookupError):
        pass
    return None


def ticks(ruta):
    try:
        with open(ruta) as f:
            campos = f.read().rsplit(")", 1)[1].split()
        return int(campos[11]) + int(campos[12])  # utime + stime
    except (FileNotFoundError, ProcessLookupError, IndexError):
        return 0


def ticks_hilos(pid):
    """Ticks del proceso, del hilo principal (la interfaz) y del puente."""
    puente, hay_puente = 0, False
    for t in glob.glob(f"/proc/{pid}/task/*"):
        try:
            with open(f"{t}/comm") as f:
                nombre = f.read().strip()
        except FileNotFoundError:
            continue
        if nombre == "copyza-puente":
            puente += ticks(f"{t}/stat")
            hay_puente = True
    if not hay_puente:
        puente = None
    return {
        "proceso": ticks(f"/proc/{pid}/stat"),
        "interfaz": ticks(f"/proc/{pid}/task/{pid}/stat"),
        "puente": puente,
    }


def medir_cpu(pid, segundos):
    """CPU durante `segundos` y PSS cada medio segundo en ese rato (máxima y
    mediana: los búferes del motor van y vienen con cada fichero, así que una
    sola lectura sale alta o baja según el momento)."""
    a, t0 = ticks_hilos(pid), time.monotonic()
    pss = []
    while time.monotonic() - t0 < segundos:
        time.sleep(0.5)
        p = pss_mib(pid)
        if p is not None:
            pss.append(p)
    b, t1 = ticks_hilos(pid), time.monotonic()
    r = {k + "_pct": round(100.0 * (b[k] - a[k]) / TICKS / (t1 - t0), 2)
         for k in a if a[k] is not None and b[k] is not None}
    if pss:
        r["pss_max_mib"] = round(max(pss), 2)
        r["pss_mediana_mib"] = round(statistics.median(pss), 2)
    return r


def ficheros_mapeados(pid):
    rutas = set()
    try:
        with open(f"/proc/{pid}/maps") as f:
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


# ---------------------------------------------------------------------------
# Entorno aislado: sway sin pantalla, bus de sesión propio y carpetas temporales
# ---------------------------------------------------------------------------

class Entorno:
    def __init__(self, app, real=False):
        self.app = app
        self.procesos = []
        # La ruta del socket de Wayland no puede pasar de 108 bytes: va en
        # el XDG_RUNTIME_DIR del usuario, no en una carpeta temporal larga.
        base_run = os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir()
        self.dir = tempfile.mkdtemp(prefix="czm.", dir=base_run)
        self.datos = tempfile.mkdtemp(prefix="copyza-medir-")
        for d in ("run", "config/copyza", "estado"):
            os.makedirs(os.path.join(self.dir, d), mode=0o700)
        self.env = {k: v for k, v in os.environ.items()
                    if k not in ("DISPLAY", "WAYLAND_DISPLAY", "SWAYSOCK",
                                 "HYPRLAND_INSTANCE_SIGNATURE", "SLINT_BACKEND",
                                 "COPYZA_RENDERIZADOR", "COPYZA_LIMITE")}
        self.env.update({
            "XDG_RUNTIME_DIR": os.path.join(self.dir, "run"),
            "XDG_CONFIG_HOME": os.path.join(self.dir, "config"),
            "XDG_STATE_HOME": os.path.join(self.dir, "estado"),
            "LANGUAGE": "es_ES",
            "NO_AT_BRIDGE": "1",
        })
        self.real_env = None
        if real:
            self.real_env = dict(self.env)
            for k in ("WAYLAND_DISPLAY", "DISPLAY", "XDG_RUNTIME_DIR"):
                if k in os.environ:
                    self.real_env[k] = os.environ[k]
        self._bus()
        self._sway()

    def _lanzar(self, orden, **kw):
        p = subprocess.Popen(orden, start_new_session=True, **kw)
        self.procesos.append(p)
        return p

    def _bus(self):
        # Sin carpetas de servicios: nada se arranca solo en este bus (ni el
        # portal, que hablaría con el compositor del usuario, ni AT-SPI).
        conf = os.path.join(self.dir, "bus.conf")
        with open(conf, "w") as f:
            f.write(f"""<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir={self.dir}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
""")
        self.bus_log = open(os.path.join(self.dir, "bus.log"), "w")
        p = self._lanzar(["dbus-daemon", f"--config-file={conf}", "--nofork",
                          "--print-address=1"],
                         stdout=subprocess.PIPE, stderr=self.bus_log, text=True, env=self.env)
        self.env["DBUS_SESSION_BUS_ADDRESS"] = p.stdout.readline().strip()
        self.bandeja_log = open(os.path.join(self.dir, "bandeja.log"), "w")
        self._lanzar([sys.executable, os.path.join(AQUI, "../humo/bandeja_falsa.py")],
                     stdout=self.bandeja_log, stderr=subprocess.STDOUT, env=self.env,
                     cwd=self.dir)
        esperar(lambda: "LISTA" in leer(self.bandeja_log.name), 10, "la bandeja falsa")

    def _sway(self):
        # Con un socket de más de 108 bytes, sway aborta al arrancar (y deja
        # un volcado): se comprueba antes de lanzarlo.
        run = self.env["XDG_RUNTIME_DIR"]
        if len(run) + len("/wayland-10.lock") > 100:
            raise RuntimeError(f"ruta demasiado larga para el socket de Wayland: {run}")
        cfg = os.path.join(self.dir, "sway.cfg")
        with open(cfg, "w") as f:
            f.write("xwayland disable\nswaybg_command -\n"
                    "output HEADLESS-1 resolution 1920x1080@60Hz\n")
        env = dict(self.env, WLR_BACKENDS="headless", WLR_RENDERER="pixman",
                   WLR_LIBINPUT_NO_DEVICES="1")
        self.sway_log = open(os.path.join(self.dir, "sway.log"), "w")
        self.sway = self._lanzar(["sway", "-c", cfg], env=env, stdout=self.sway_log,
                                 stderr=subprocess.STDOUT)
        run = self.env["XDG_RUNTIME_DIR"]
        esperar(lambda: glob.glob(f"{run}/wayland-*[0-9]") and glob.glob(f"{run}/sway-ipc.*"),
                10, "sway sin pantalla")
        self.env["WAYLAND_DISPLAY"] = os.path.basename(glob.glob(f"{run}/wayland-*[0-9]")[0])
        self.env["SWAYSOCK"] = glob.glob(f"{run}/sway-ipc.*")[0]

    def ajustes(self, **campos):
        with open(os.path.join(self.dir, "config/copyza/ajustes.json"), "w") as f:
            json.dump(dict({"version": 1, "al_terminar": "nada"}, **campos), f)

    def cerrar(self):
        # sway se cierra con `swaymsg exit` y se le espera: un sway que aborta
        # deja un volcado, y cada volcado es un crash visible para el usuario.
        if getattr(self, "sway", None) and "SWAYSOCK" in self.env:
            subprocess.run(["swaymsg", "exit"], env=self.env, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=10)
            try:
                self.sway.wait(timeout=10)
            except subprocess.TimeoutExpired:
                pass
        for p in reversed(self.procesos):
            try:
                os.killpg(p.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        for p in reversed(self.procesos):
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(p.pid, signal.SIGKILL)
                p.wait()
        shutil.rmtree(self.dir, ignore_errors=True)
        shutil.rmtree(self.datos, ignore_errors=True)


def leer(ruta):
    try:
        with open(ruta) as f:
            return f.read()
    except FileNotFoundError:
        return ""


def esperar(cond, plazo, que):
    fin = time.monotonic() + plazo
    while time.monotonic() < fin:
        if cond():
            return
        time.sleep(0.05)
    raise RuntimeError(f"no arrancó {que}")


def crear_origen(dir_, nombre, ficheros, tam):
    ruta = os.path.join(dir_, nombre)
    if not os.path.isdir(ruta):
        os.makedirs(ruta)
        for i in range(ficheros):
            with open(os.path.join(ruta, f"f{i:04}"), "wb") as f:
                f.write(os.urandom(tam))
    return ruta


# ---------------------------------------------------------------------------
# Una sesión de la aplicación
# ---------------------------------------------------------------------------

class Sesion:
    """copyza-app con COPYZA_MEDIR=1; lee sus marcas en un hilo aparte."""

    def __init__(self, ent, args=(), extra=None, salir_ms=None):
        env = dict(ent.env, COPYZA_MEDIR="1", **(extra or {}))
        if salir_ms:
            env["COPYZA_MEDIR_SALIR_MS"] = str(salir_ms)
        self.ent = ent
        self.marcas = queue.Queue()
        self.lineas = []
        self.t0 = time.time_ns()
        self.proc = subprocess.Popen([ent.app, *args], env=env, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True,
                                     start_new_session=True)
        threading.Thread(target=self._leer, daemon=True).start()

    def _leer(self):
        for linea in self.proc.stdout:
            partes = linea.strip().split(" ", 1)
            self.lineas.append(partes)
            self.marcas.put(partes)

    def esperar(self, clave, plazo=30.0, valor=None):
        fin = time.monotonic() + plazo
        while True:
            resto = fin - time.monotonic()
            if resto <= 0:
                raise RuntimeError(f"no llegó {clave} {valor or ''}")
            try:
                m = self.marcas.get(timeout=resto)
            except queue.Empty:
                continue
            if m[0] == clave and (valor is None or (len(m) > 1 and m[1] == str(valor))):
                return m[1] if len(m) > 1 else ""

    def marca(self, clave):
        for m in reversed(self.lineas):
            if m[0] == clave:
                return m[1] if len(m) > 1 else ""
        return None

    def terminar(self, plazo=40):
        try:
            self.proc.wait(timeout=plazo)
        except subprocess.TimeoutExpired:
            for sig in (signal.SIGTERM, signal.SIGKILL):
                try:
                    os.killpg(self.proc.pid, sig)
                except ProcessLookupError:
                    break
                time.sleep(0.5)
            self.proc.wait()
        fl = self.marca("FLUIDEZ")
        return json.loads(fl) if fl else None


def otra_instancia(ent, args):
    """Manda una copia a la instancia que ya corre (sale enseguida, sin ventana)."""
    r = subprocess.run([ent.app, *args], env=ent.env, stdout=subprocess.DEVNULL,
                       stderr=subprocess.PIPE, text=True, timeout=20)
    if r.returncode != 0:
        raise RuntimeError(f"la segunda instancia falló: {r.stderr}")


def mediana(sesiones, clave):
    v = [s[clave] for s in sesiones if s.get(clave) is not None]
    return round(statistics.median(v), 2) if v else None


def resumir(sesiones):
    claves = sorted({k for s in sesiones for k, v in s.items() if isinstance(v, (int, float))})
    r = {k: mediana(sesiones, k) for k in claves}
    fl = [s["fluidez"] for s in sesiones if s.get("fluidez")]
    if fl:
        r["fluidez"] = {
            "fotograma_max_ms": max(f["fotograma_ms"]["max"] for f in fl),
            "fotograma_p99_ms": max(f["fotograma_ms"]["p99"] for f in fl),
            "latencia_p50_ms": statistics.median(f["latencia_ms"]["p50"] for f in fl),
            "latencia_p99_ms": max(f["latencia_ms"]["p99"] for f in fl),
            "intervalo_p50_ms": statistics.median(f["intervalo_ms"]["p50"] for f in fl),
            "intervalo_p99_ms": max(f["intervalo_ms"]["p99"] for f in fl),
            "aplicar_max_ms": max(f["aplicar_ms"]["max"] for f in fl),
            "fotogramas": sum(f["fotograma_ms"]["n"] for f in fl),
        }
    r["sesiones"] = len(sesiones)
    r["muestras"] = [{k: v for k, v in x.items() if k != "fluidez"} for x in sesiones]
    return r


# ---------------------------------------------------------------------------
# Fases
# ---------------------------------------------------------------------------

def fase_arranque(ent, n, rutas_frio, env=None, frio=True):
    def una(fria):
        if fria:
            expulsar_cache(rutas_frio)
            time.sleep(0.3)
        t0 = time.time_ns()
        p = subprocess.run([ent.app, "--salir-tras-primer-fotograma"], env=env or ent.env,
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
                           timeout=20)
        for linea in p.stdout.splitlines():
            if linea.startswith("PRIMER_FOTOGRAMA "):
                return (int(linea.split()[1]) - t0) / 1e6
        raise RuntimeError(f"sin PRIMER_FOTOGRAMA (código {p.returncode})")

    r = {}
    for nombre, fria in (("caliente", False), ("frio", True)):
        if fria and not frio:
            continue
        una(False)  # la primera, para calentar (no cuenta)
        t = []
        for _ in range(n):
            t.append(una(fria))
            time.sleep(0.3)
        r[nombre] = {"mediana_ms": round(statistics.median(t), 1), "min_ms": round(min(t), 1),
                     "max_ms": round(max(t), 1), "muestras_ms": [round(x, 1) for x in t]}
        print(f"  arranque {nombre}: {r[nombre]['mediana_ms']} ms (mediana de {n})", flush=True)
    return r


def fase_reposo(ent, rutas):
    ent.ajustes()
    res = []
    for _ in range(3):
        s = Sesion(ent, salir_ms=9000)
        s.esperar("PRIMER_FOTOGRAMA")
        time.sleep(3)
        r = medir_cpu(s.proc.pid, 5)
        rutas |= ficheros_mapeados(s.proc.pid)
        s.terminar()
        res.append(r)
    out = resumir(res)
    print(f"  reposo: {out}", flush=True)
    return out


def sesion_copia(ent, nivel, cerrar_ventana=False, reducir_movimiento=False):
    ent.ajustes(nivel_por_defecto=nivel, reducir_movimiento=reducir_movimiento)
    origen = crear_origen(ent.datos, "origen-copia", 40, 4 << 20)  # 160 MB
    destino = tempfile.mkdtemp(dir=ent.datos)
    s = Sesion(ent, [origen, destino], {"COPYZA_LIMITE": str(LIMITE)}, salir_ms=17000)
    s.esperar("PRIMER_FOTOGRAMA")
    time.sleep(3)
    if cerrar_ventana:
        subprocess.run(["swaymsg", "kill"], env=ent.env, stdout=subprocess.DEVNULL, check=True)
        time.sleep(1.5)
    r = medir_cpu(s.proc.pid, 10)
    r["fluidez"] = s.terminar()
    shutil.rmtree(destino, ignore_errors=True)
    return r


def fase_copia(ent):
    out = {}
    # Con «reducir movimiento», la barra salta en cada tic en vez de
    # deslizarse: dice cuánto de la CPU es la animación.
    for nombre, nivel, quieto in (("normal", "normal", False),
                                  ("detallado", "detallado", False),
                                  ("normal_sin_movimiento", "normal", True),
                                  ("detallado_sin_movimiento", "detallado", True)):
        out[nombre] = resumir([sesion_copia(ent, nivel, reducir_movimiento=quieto)
                               for _ in range(3)])
        print(f"  copia, {nombre}: {out[nombre]}", flush=True)
    return out


def fase_oculta(ent):
    antes = leer(ent.bandeja_log.name).count("NOTIFICACION")
    out = resumir([sesion_copia(ent, "normal", cerrar_ventana=True) for _ in range(3)])
    # La primera vez que se oculta, la aplicación lo dice con una notificación.
    out["ocultada_en_la_bandeja"] = leer(ent.bandeja_log.name).count("NOTIFICACION") > antes
    print(f"  oculta: {out}", flush=True)
    return out


def fase_diez(ent):
    ent.ajustes()
    origen = crear_origen(ent.datos, "origen-diez", 20, 4 << 20)  # 80 MB
    res = []
    for _ in range(3):
        destinos = [tempfile.mkdtemp(dir=ent.datos) for _ in range(10)]
        s = Sesion(ent, extra={"COPYZA_LIMITE": str(LIMITE // 2)}, salir_ms=16000)
        s.esperar("PRIMER_FOTOGRAMA")
        for d in destinos:
            otra_instancia(ent, [origen, d])
        time.sleep(3)
        r = medir_cpu(s.proc.pid, 5)
        s.terminar()
        res.append(r)
        for d in destinos:
            shutil.rmtree(d, ignore_errors=True)
    out = resumir(res)
    print(f"  diez tareas: {out}", flush=True)
    return out


def fase_cien(ent):
    """Dos veces: dejando abiertas las 100 tarjetas terminadas (lo que hace la
    aplicación si nadie las cierra) y cerrando cada una al terminar."""
    return {"tarjetas_abiertas": cien(ent, False), "tarjetas_cerradas": cien(ent, True)}


def cien(ent, cerrar):
    ent.ajustes()
    origen = crear_origen(ent.datos, "origen-cien", 20, 64 << 10)  # 1,3 MB
    extra = {"COPYZA_MEDIR_CERRAR_TERMINADAS": "1"} if cerrar else {}
    s = Sesion(ent, extra=extra, salir_ms=120000)
    s.esperar("PRIMER_FOTOGRAMA")
    time.sleep(3)
    antes = pss_mib(s.proc.pid)
    destinos = []
    t0 = time.monotonic()
    for i in range(1, 101):
        d = tempfile.mkdtemp(dir=ent.datos)
        destinos.append(d)
        otra_instancia(ent, [origen, d])
        s.esperar("TERMINADAS", 30, valor=i)
    duracion = time.monotonic() - t0
    time.sleep(5)
    despues = pss_mib(s.proc.pid)
    cpu = medir_cpu(s.proc.pid, 5)
    os.kill(s.proc.pid, signal.SIGTERM)
    s.terminar(10)
    for d in destinos:
        shutil.rmtree(d, ignore_errors=True)
    out = {"pss_antes_mib": round(antes, 2), "pss_despues_mib": round(despues, 2),
           "crece_mib": round(despues - antes, 2), "segundos": round(duracion, 1),
           "cpu_reposo_despues": cpu}
    print(f"  cien copias ({'cerrando' if cerrar else 'sin cerrar'} las tarjetas): {out}",
          flush=True)
    return out


def fase_motor(ent):
    """La misma copia frenada con la CLI: cuánta memoria es del motor."""
    cli = os.path.join(os.path.dirname(ent.app), "copyza")
    origen = crear_origen(ent.datos, "origen-copia", 40, 4 << 20)
    res = []
    for _ in range(3):
        destino = os.path.join(tempfile.mkdtemp(dir=ent.datos), "d")
        p = subprocess.Popen([cli, "cp", "--limite", str(LIMITE), origen, destino],
                             env=ent.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(8)
        r = medir_cpu(p.pid, 5)
        p.terminate()
        p.wait()
        res.append(r)
        shutil.rmtree(os.path.dirname(destino), ignore_errors=True)
    out = resumir(res)
    print(f"  la CLI con la misma copia: {out}", flush=True)
    return out


def fase_respuesta(ent):
    ent.ajustes()
    origen = crear_origen(ent.datos, "origen-copia", 40, 4 << 20)
    res = []
    for _ in range(5):
        destino = tempfile.mkdtemp(dir=ent.datos)
        s = Sesion(ent, [origen, destino],
                   {"COPYZA_LIMITE": str(LIMITE), "COPYZA_MEDIR_RESPUESTA": "3000"},
                   salir_ms=12000)
        s.esperar("PRIMER_FOTOGRAMA")
        r = json.loads(s.esperar("RESPUESTA", 15))
        s.terminar()
        res.append(r)
        shutil.rmtree(destino, ignore_errors=True)
    out = {k: {"mediana": mediana(res, k), "max": max(r[k] for r in res if k in r)}
           for k in sorted({k for r in res for k in r})}
    out["sesiones"] = len(res)
    print(f"  respuesta: {out}", flush=True)
    out["muestras"] = res
    return out


def fase_velocidad(ent, args):
    """GUI frente a CLI con copyza-bench: las dos en el mismo catálogo."""
    bench = os.path.join(RAIZ, "target/release/copyza-bench")
    cli = os.path.join(RAIZ, "target/release/copyza")
    catalogo = os.path.join(ent.dir, "herramientas.toml")
    with open(catalogo, "w") as f:
        f.write(f"""
[[herramienta]]
nombre = "copyza-cli"
descripcion = "copyza cp con sus valores por defecto"
sistemas = ["linux"]
comando = ["{cli}", "cp", "{{origen}}", "{{destino}}"]

[[herramienta]]
nombre = "copyza-app"
descripcion = "La misma copia desde la ventana (copyza-app ORIGEN DESTINO), hasta que termina"
sistemas = ["linux"]
comando = ["{os.path.join(AQUI, 'copia_gui.sh')}", "{ent.app}", "{{origen}}", "{{destino}}"]
""")
    ent.ajustes()
    salida = os.path.join(ent.datos, "bench-results")
    orden = [bench, "run", "--corpus", args.corpus, "--destino", args.destino,
             "--herramientas", catalogo, "--repeticiones", str(args.repeticiones_velocidad),
             "--salida", salida, "--maquina", "portátil de desarrollo (medir.py, GUI frente a CLI)"]
    for c in args.conjuntos.split(","):
        orden += ["--conjunto", c]
    r = subprocess.run(orden, env=dict(ent.env, COPYZA_MEDIR_SALIR_AL_TERMINAR="1"),
                       stdout=subprocess.PIPE, text=True, check=True)
    print(r.stdout, flush=True)
    jsons = sorted(glob.glob(os.path.join(salida, "*.json")))
    datos = json.load(open(jsons[-1])) if jsons else None
    if args.salida and jsons:
        shutil.copy(jsons[-1], os.path.splitext(args.salida)[0] + "-velocidad.json")
    # La duración de cada copia según el propio motor (su historial): sin el
    # arranque de la ventana ni el del proceso.
    h = subprocess.run([cli, "historial", "--json", "-n", "1000"], env=ent.env,
                       stdout=subprocess.PIPE, text=True, check=True)
    motor = {}
    for linea in h.stdout.splitlines():
        e = json.loads(linea)
        texto = json.dumps(e["peticion"], ensure_ascii=False)
        quien = "copyza-app" if ".copyza-app-" in texto else "copyza-cli"
        conjunto = next((c for c in args.conjuntos.split(",") if f"/{c}" in texto), "?")
        motor.setdefault(f"{conjunto} {quien}", []).append(e["informe"]["duracion_ms"])
    motor = {k: {"mediana_ms": statistics.median(v), "muestras_ms": sorted(v)}
             for k, v in sorted(motor.items())}
    print(f"  duración según el motor: {motor}", flush=True)
    return {"resumen_md": r.stdout, "detalle": datos, "motor": motor}


def esperar_calma(maximo, plazo=900):
    """Espera a que la carga de 1 min baje de `maximo` (compilaciones o tests
    de otros en marcha falsean todas las cifras). Devuelve la carga."""
    fin = time.monotonic() + plazo
    avisado = False
    while os.getloadavg()[0] >= maximo and time.monotonic() < fin:
        if not avisado:
            print(f"  esperando a que la carga ({os.getloadavg()[0]:.1f}) baje de {maximo}…",
                  flush=True)
            avisado = True
        time.sleep(5)
    return round(os.getloadavg()[0], 2)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--app", default=os.path.join(RAIZ, "target/release/copyza-app"))
    ap.add_argument("--fases",
                    default="arranque,reposo,copia,oculta,diez,cien,motor,respuesta")
    ap.add_argument("--extra", action="append", default=[],
                    help="variable de entorno para la aplicación, p. ej. MALLOC_ARENA_MAX=2")
    ap.add_argument("--repeticiones", type=int, default=10, help="arranques de cada tipo")
    ap.add_argument("--escritorio-real", action="store_true",
                    help="repite el arranque en caliente en el escritorio de verdad")
    ap.add_argument("--corpus", default=os.path.expanduser("~/copyza-bench/corpus"))
    ap.add_argument("--destino", default=os.path.expanduser("~/copyza-bench/destino-gui"))
    ap.add_argument("--conjuntos", default="pequenos,grandes")
    ap.add_argument("--repeticiones-velocidad", type=int, default=5)
    ap.add_argument("--carga-maxima", type=float, default=3.0,
                    help="no empieza cada fase hasta que la carga de 1 min baje de esto")
    ap.add_argument("--salida")
    args = ap.parse_args()
    if not os.path.exists(args.app):
        sys.exit(f"falta {args.app}: cargo build --release -p copyza-app -p copyza-cli")

    # Con SIGTERM (un `timeout`, por ejemplo) también se cierran sway, el bus
    # y la aplicación, y se borran las carpetas temporales.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("interrumpido"))
    fases = args.fases.split(",")
    resultados = {"app": args.app, "fecha": time.strftime("%Y-%m-%d %H:%M"),
                  "carga_al_empezar": os.getloadavg()[0]}
    ent = Entorno(args.app, real=args.escritorio_real)
    ent.env.update(dict(e.split("=", 1) for e in args.extra))
    resultados["extra"] = args.extra
    try:
        rutas = {args.app}
        r = Sesion(ent, salir_ms=1500)  # recoge las bibliotecas para el frío
        r.esperar("PRIMER_FOTOGRAMA")
        rutas |= ficheros_mapeados(r.proc.pid)
        r.terminar()
        for fase in fases:
            print(f"== {fase}", flush=True)
            resultados.setdefault("carga_al_empezar_cada_fase", {})[fase] = esperar_calma(
                args.carga_maxima)
            if fase == "arranque":
                resultados["arranque"] = fase_arranque(ent, args.repeticiones, rutas)
                if ent.real_env:
                    resultados["arranque_escritorio_real"] = fase_arranque(
                        ent, args.repeticiones, rutas, env=ent.real_env, frio=False)
            elif fase == "reposo":
                resultados["reposo"] = fase_reposo(ent, rutas)
            elif fase == "copia":
                resultados["copia"] = fase_copia(ent)
            elif fase == "oculta":
                resultados["oculta"] = fase_oculta(ent)
            elif fase == "diez":
                resultados["diez"] = fase_diez(ent)
            elif fase == "cien":
                resultados["cien"] = fase_cien(ent)
            elif fase == "motor":
                resultados["motor"] = fase_motor(ent)
            elif fase == "respuesta":
                resultados["respuesta"] = fase_respuesta(ent)
            elif fase == "velocidad":
                resultados["velocidad"] = fase_velocidad(ent, args)
            else:
                sys.exit(f"fase desconocida: {fase}")
        resultados["carga_al_acabar"] = os.getloadavg()[0]
    finally:
        ent.cerrar()
    if args.salida:
        with open(args.salida, "w") as f:
            json.dump(resultados, f, ensure_ascii=False, indent=1)


if __name__ == "__main__":
    main()
