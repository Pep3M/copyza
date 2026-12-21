# SPDX-License-Identifier: GPL-3.0-or-later
"""Bandeja y servidor de notificaciones de mentira para escritorio.sh.

Ocupa `org.kde.StatusNotifierWatcher` y `org.freedesktop.Notifications` en el
bus de sesión de `dbus-run-session` y escribe lo que recibe. Si existe el
fichero `pulsar-salir`, elige «Salir» en el menú de cada icono nuevo.
"""

import os

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

WATCHER = "org.kde.StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
MENU = "com.canonical.dbusmenu"
NOTIF = "org.freedesktop.Notifications"

DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()


def decir(*partes):
    print(*partes, flush=True)


class Bandeja(dbus.service.Object):
    @dbus.service.method(WATCHER, in_signature="s", sender_keyword="quien")
    def RegisterStatusNotifierItem(self, servicio, quien=None):
        ruta = servicio if servicio.startswith("/") else "/StatusNotifierItem"
        GLib.timeout_add(500, mirar, quien, ruta, {"ultima": None, "pulsado": False})

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, interfaz, nombre):
        return self.GetAll(interfaz)[nombre]

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, interfaz):
        return {
            "IsStatusNotifierHostRegistered": True,
            "ProtocolVersion": dbus.Int32(0),
            "RegisteredStatusNotifierItems": dbus.Array([], signature="s"),
        }

    @dbus.service.signal(WATCHER, signature="s")
    def StatusNotifierItemRegistered(self, servicio):
        pass


class Notificaciones(dbus.service.Object):
    @dbus.service.method(NOTIF, in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app, reemplaza, icono, titulo, cuerpo, acciones, pistas, plazo):
        decir("NOTIFICACION", titulo, "|", cuerpo)
        return dbus.UInt32(1)

    @dbus.service.method(NOTIF, out_signature="as")
    def GetCapabilities(self):
        return ["body"]

    @dbus.service.method(NOTIF, out_signature="ssss")
    def GetServerInformation(self):
        return ("falsa", "copyza", "1", "1.2")


def mirar(quien, ruta, visto):
    """Cada medio segundo, mientras el icono exista: descripción y menú."""
    try:
        item = bus.get_object(quien, ruta, introspect=False)
        propiedades = dbus.Interface(item, dbus.PROPERTIES_IFACE)
        descripcion = str(propiedades.Get(ITEM, "ToolTip")[2])
        if descripcion != visto["ultima"]:
            visto["ultima"] = descripcion
            decir("DESCRIPCION", descripcion)
        if visto["pulsado"]:
            return True
        visto["pulsado"] = True
        ruta_menu = propiedades.Get(ITEM, "Menu")
        menu = dbus.Interface(bus.get_object(quien, ruta_menu, introspect=False), MENU)
        _, (_, _, hijos) = menu.GetLayout(0, -1, [], signature="iias")
        titulos = {str(p.get("label", "-")): int(i) for i, p, _ in hijos}
        decir("MENU", " / ".join(titulos))
        if os.path.exists("pulsar-salir"):
            menu.Event(titulos["Salir"], "clicked", "", dbus.UInt32(0), signature="isvu")
        return True
    except dbus.DBusException as e:
        decir("ICONO FUERA", e.get_dbus_name())
        return False


nombres = [dbus.service.BusName(WATCHER, bus), dbus.service.BusName(NOTIF, bus)]
objetos = [
    Bandeja(bus, "/StatusNotifierWatcher"),
    Notificaciones(bus, "/org/freedesktop/Notifications"),
]
bucle = GLib.MainLoop()
GLib.timeout_add_seconds(300, bucle.quit)
decir("LISTA")
bucle.run()
