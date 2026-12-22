#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Prueba de humo del escritorio de verdad (fase3 §7.G): bandeja, notificación,
# vigilia e instancia única con el binario y una ventana real. Solo la lanza
# prueba-rama.yml en los runners, nunca un test ni la máquina del usuario
# (fase3 §5.2). Uso: escritorio.sh RUTA/copyza-app
#
# La aplicación sale sola a los COPYZA_PRUEBA_ESCRITORIO segundos y, si no lo
# hiciera, este script la mata: no puede quedar nada colgado.
#
# En Linux tiene que correr dentro de `xvfb-run` y `dbus-run-session`: la
# bandeja y las notificaciones las hace bandeja_falsa.py en ese bus aparte.
set -u
aqui=$(cd "$(dirname "$0")" && pwd)
app=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
dir=$(mktemp -d)
cd "$dir" || exit 1
# --- K: la app sale en el idioma del sistema y los runners están en
# inglés; este script busca los textos en español (sys-locale mira LANGUAGE
# antes que LC_ALL y LANG en Linux). ---
export LANGUAGE=es_ES
export XDG_RUNTIME_DIR="$dir/run" XDG_STATE_HOME="$dir/estado" XDG_CONFIG_HOME="$dir/config"
mkdir -m 700 run
fallos=0
pids=()

limpiar() {
  for p in ${pids[@]+"${pids[@]}"}; do kill "$p" 2>/dev/null; done
}
trap limpiar EXIT

comprobar() { # comprobar "qué" orden...
  local que=$1
  shift
  if "$@"; then echo "BIEN  $que"; else echo "MAL   $que"; fallos=$((fallos + 1)); fi
}

# Espera (hasta 60 s) a que la orden dé verdadero.
hasta() {
  local n=0
  until "$@"; do
    n=$((n + 1))
    [ "$n" -gt 300 ] && return 1
    sleep 0.2
  done
}

vivo() { kill -0 "$1" 2>/dev/null; }
muerto() { ! vivo "$1"; }

# Espera a que acabe y deja su código en $codigo.
acabar() {
  hasta muerto "$1" || kill -9 "$1" 2>/dev/null
  wait "$1"
  codigo=$?
}

vigilancia() {
  case "$(uname -s)" in
    Linux) systemd-inhibit --list --no-pager 2>/dev/null | grep Copyza ;;
    Darwin) pmset -g assertions | grep -i "copyza-app\|Copiando ficheros" ;;
    *) powercfg //requests | grep -i "copyza-app" ;;
  esac
}
sin_vigilancia() { ! vigilancia >/dev/null; }
copiadas() {
  diff -r origen uno/origen >/dev/null 2>&1 && diff -r origen dos/origen >/dev/null 2>&1
}
sin_quejas() {
  ! grep -i "no se pudo\|failed\|panick\|sin bandeja\|sin identidad" app.log
}
sin_plazo() { ! grep -q '^BANDEJA' salir.log; }

mkdir origen
for i in 1 2 3 4 5; do head -c 2000000 /dev/urandom > "origen/f$i"; done

if [ "$(uname -s)" = Linux ]; then
  COPYZA_PRUEBA_ESCRITORIO=2 "$app" > sin.log 2>&1 &
  pids+=($!)
  acabar $!
  comprobar "sin bandeja: sale con 0" [ "$codigo" = 0 ]
  comprobar "sin bandeja: lo detecta" grep -q '^BANDEJA false' sin.log

  python3 "$aqui/bandeja_falsa.py" > falsa.log 2>&1 &
  pids+=($!)
  comprobar "la bandeja falsa arranca" hasta grep -q '^LISTA' falsa.log
fi

# 1 MB/s por copia: unos 10 s con la vigilia tomada.
COPYZA_PRUEBA_ESCRITORIO=25 COPYZA_LIMITE=1000000 "$app" origen uno > app.log 2>&1 &
primera=$!
pids+=("$primera")
comprobar "la primera abre su ventana" hasta grep -q '^LISTA' app.log
comprobar "vigilia tomada durante la copia" hasta vigilancia

"$app" origen dos > segunda.log 2>&1 &
segunda=$!
pids+=("$segunda")
acabar "$segunda"
comprobar "la segunda instancia sale con 0" [ "$codigo" = 0 ]
comprobar "la segunda no abre ventana ni se queja" [ ! -s segunda.log ]
comprobar "la primera sigue" vivo "$primera"
comprobar "las dos copias terminan" hasta copiadas
comprobar "vigilia suelta al terminar" hasta sin_vigilancia
comprobar "y la aplicación sigue abierta entonces" vivo "$primera"
acabar "$primera"
comprobar "la primera sale con 0" [ "$codigo" = 0 ]
comprobar "hay bandeja" grep -q '^BANDEJA true' app.log
comprobar "sin quejas del sistema" sin_quejas

if [ "$(uname -s)" = Linux ]; then
  comprobar "icono con su menú" grep -q '^MENU .*Mostrar Copyza.*Pausar todas.*Salir' falsa.log
  comprobar "la descripción lleva el progreso" grep -q '^DESCRIPCION Copyza · .*%' falsa.log
  comprobar "una notificación por copia" [ "$(grep -c '^NOTIFICACION Copia terminada' falsa.log)" = 2 ]
  # «Salir» desde el menú, sin copias: termina antes de su plazo.
  touch pulsar-salir
  COPYZA_PRUEBA_ESCRITORIO=50 "$app" > salir.log 2>&1 &
  pids+=($!)
  acabar $!
  comprobar "«Salir» del menú termina con 0" [ "$codigo" = 0 ]
  comprobar "y sin esperar a su plazo" sin_plazo
fi

for f in *.log; do echo "--- $f"; tail -40 "$f"; done
echo "FALLOS $fallos"
[ "$fallos" = 0 ]
