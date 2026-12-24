#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Humo y medidas de la ventana en el portátil de desarrollo, sin tocar el
# escritorio del usuario y sin dejar volcados (fase3 §5.2 y fase3-rediseno
# §4.1). Uso, desde cualquier carpeta:
#
#   local.sh humo  [RUTA/copyza-app]        primer fotograma y escritorio.sh
#   local.sh medir [opciones de medir.py]   medir.py (lanza su propio Xvfb)
#
# Por defecto usa target/debug/copyza-app para el humo y
# target/release/copyza-app para medir (compilarlos antes, bajo el cerrojo).
#
# Qué aísla:
# - Pantalla: Xvfb (xvfb-run o el de medir.py), sin WAYLAND_DISPLAY ni
#   DISPLAY del usuario: ninguna ventana sale en su sesión.
# - Bus de sesión: dbus-run-session con bus-minimo.conf, sin carpetas de
#   servicios. Con el bus normal se activan xdg-desktop-portal(-hyprland/-gtk)
#   y at-spi-bus-launcher, que sin Wayland revientan y dejan volcados (en
#   Omarchy, un crash en pantalla cada uno).
# - Carpetas: HOME, XDG_CONFIG_HOME, XDG_STATE_HOME, XDG_DATA_HOME,
#   XDG_CACHE_HOME y XDG_RUNTIME_DIR temporales: ni los ajustes, ni los
#   diarios, ni el historial del usuario.
#
# Al final compara `coredumpctl` con lo que había al empezar: si hay algún
# volcado nuevo, lo lista y sale con 1 aunque lo demás haya ido bien.
set -u
aqui=$(cd "$(dirname "$0")" && pwd)
raiz=$(cd "$aqui/../../.." && pwd)
orden=${1:-humo}
[ $# -gt 0 ] && shift

desde=$(date '+%Y-%m-%d %H:%M:%S')
volcados() {
  coredumpctl list --no-pager --no-legend --since "$desde" 2>/dev/null | grep -v '^No coredumps' || true
}
antes=$(volcados | wc -l)

tmp=$(mktemp -d "${TMPDIR:-/tmp}/copyza-local.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir -p -m 700 "$tmp/home" "$tmp/config" "$tmp/estado" "$tmp/datos" "$tmp/cache" "$tmp/run"

# Entorno limpio: solo lo imprescindible del de fuera.
limpio=(env -i
  PATH="/usr/bin:/bin:${PATH:-}"
  LANG="${LANG:-C.UTF-8}"
  TERM="${TERM:-dumb}"
  HOME="$tmp/home"
  XDG_CONFIG_HOME="$tmp/config"
  XDG_STATE_HOME="$tmp/estado"
  XDG_DATA_HOME="$tmp/datos"
  XDG_CACHE_HOME="$tmp/cache"
  XDG_RUNTIME_DIR="$tmp/run"
  NO_AT_BRIDGE=1
  GTK_A11Y=none)

codigo=0
case "$orden" in
  humo)
    app=${1:-$raiz/target/debug/copyza-app}
    [ -x "$app" ] || { echo "falta $app: cargo build -p copyza-app" >&2; exit 2; }
    app=$(cd "$(dirname "$app")" && pwd)/$(basename "$app")
    # Lo mismo que prueba-rama.yml: el primer fotograma y escritorio.sh.
    "${limpio[@]}" timeout 120 xvfb-run -a \
      dbus-run-session --config-file="$aqui/bus-minimo.conf" -- \
      bash -c '
        set -u
        timeout 30 "$1" --salir-tras-primer-fotograma > "$2/humo.txt" 2>&1
        if grep -q "^PRIMER_FOTOGRAMA " "$2/humo.txt"; then
          echo "BIEN  primer fotograma"
        else
          echo "MAL   primer fotograma"; cat "$2/humo.txt"; exit 1
        fi
        bash "$3/escritorio.sh" "$1"
      ' humo "$app" "$tmp" "$aqui" || codigo=$?
    ;;
  medir)
    # medir.py arranca su propio Xvfb y su propio bus con bus-minimo.conf.
    "${limpio[@]}" python3 "$raiz/crates/copyza-app/medir/medir.py" "$@" || codigo=$?
    ;;
  *)
    echo "uso: $0 humo [APP] | medir [opciones de medir.py]" >&2
    exit 2
    ;;
esac

nuevos=$(volcados)
if [ "$(printf '%s' "$nuevos" | grep -c .)" -gt "$antes" ]; then
  echo "VOLCADOS NUEVOS desde $desde:"
  echo "$nuevos"
  codigo=1
else
  echo "VOLCADOS ninguno nuevo"
fi
echo "RESULTADO $orden: código $codigo"
exit "$codigo"
