#!/usr/bin/env python3
"""Vuelca el árbol de accesibilidad (AT-SPI) de las apps del escritorio cuyo
nombre o PID se pasa. Es lo que «ve» un lector de pantalla como Orca.
Uso: python3 spikes/arbol_a11y.py <pid>

Ojo: AccessKit (Slint) solo se registra si org.a11y.Status IsEnabled es true
(lo activa Orca; sin lector se puede activar con busctl, ver el informe)."""
import sys
import warnings
warnings.filterwarnings("ignore", category=DeprecationWarning)
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

def volcar(nodo, nivel=0, max_nivel=25):
    try:
        rol = nodo.get_role_name()
        nombre = nodo.get_name() or ""
        valor = ""
        try:
            v = nodo.get_value()
            if v:
                valor = f" valor={v.get_current_value():.1f}/{v.get_maximum_value():.0f}"
        except Exception:
            pass
        texto = ""
        try:
            t = nodo.get_text()
            if t:
                texto = " texto=" + repr(t.get_text(0, min(t.get_character_count(), 60)))
        except Exception:
            pass
        acciones = ""
        try:
            a = nodo.get_action_iface()
            if a and a.get_n_actions():
                acciones = " acciones=" + ",".join(a.get_action_name(i) for i in range(a.get_n_actions()))
        except Exception:
            pass
        if rol not in ("panel", "section", "filler") or nombre or texto:
            print("  " * nivel + f"[{rol}] {nombre!r}{valor}{texto}{acciones}")
        if nivel < max_nivel:
            for i in range(nodo.get_child_count()):
                volcar(nodo.get_child_at_index(i), nivel + 1, max_nivel)
    except Exception as e:
        print("  " * nivel + f"(error {e})")

pid = int(sys.argv[1])
escritorio = Atspi.get_desktop(0)
for i in range(escritorio.get_child_count()):
    app = escritorio.get_child_at_index(i)
    try:
        if app.get_process_id() == pid:
            volcar(app)
    except Exception:
        pass
