#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# copia_gui.sh APP ORIGEN DESTINO: la copia de copyza-bench («DESTINO no
# existe y acaba con el contenido de ORIGEN») hecha desde la ventana. La
# aplicación copia ORIGEN *dentro* de una carpeta, así que se copia a una
# carpeta temporal al lado y se renombra (mismo volumen: instantáneo). Sale
# cuando termina la copia (COPYZA_MEDIR_SALIR_AL_TERMINAR=1). Lo lanza
# medir.py --fases velocidad, dentro de su sway sin pantalla.
set -eu
app=$1 origen=$2 destino=$3
tmp="$(dirname "$destino")/.copyza-app-$$"
mkdir "$tmp"
COPYZA_MEDIR=1 COPYZA_MEDIR_SALIR_AL_TERMINAR=1 "$app" "$origen" "$tmp" > /dev/null
mv "$tmp/$(basename "$origen")" "$destino"
rmdir "$tmp"
