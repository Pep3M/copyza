#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Último paso del release (fase7 §7): con todos los artefactos en una
carpeta, escribe

- SHA256SUMS (formato de sha256sum);
- copyza-actualizacion.json, el JSON de las actualizaciones (sin firmar: lo
  firma release.yml con minisign si hay clave);
- los manifiestos de winget, Scoop, Homebrew, AUR (PKGBUILD y .SRCINFO) y
  Flathub, con la versión y las sumas puestas;
- notas.md, la sección de la versión en CHANGELOG.md.

Solo biblioteca estándar. Uso:

    empaquetado/rellenar.py --version 0.9.0-beta.1 --artefactos dist \\
        --salida publicar [--commit SHA] [--fecha AAAA-MM-DD] [--estricto]

Con --estricto (release de verdad) falta un artefacto → error; sin él (modo
prueba) se avisa y el hueco queda como FALTA.
"""

import argparse
import datetime
import hashlib
import json
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
URL = "https://github.com/Pep3M/copyza/releases/download/v{version}/{nombre}"

# Clave en el JSON de actualizaciones y en las plantillas → nombre del
# fichero. Las claves del JSON son las de Instalacion::clave_artefacto
# (crates/copyza-version/src/actualizar.rs).
def artefactos(v):
    return {
        "windows-x86_64-msi": f"copyza-{v}-windows-x86_64.msi",
        "windows-x86_64-zip": f"copyza-{v}-windows-x86_64.zip",
        "windows-aarch64-msi": f"copyza-{v}-windows-aarch64.msi",
        "windows-aarch64-zip": f"copyza-{v}-windows-aarch64.zip",
        "macos-dmg": f"copyza-{v}-macos-universal.dmg",
        "linux-x86_64-appimage": f"copyza-{v}-linux-x86_64.AppImage",
        "linux-x86_64-tar": f"copyza-{v}-linux-x86_64.tar.gz",
        "linux-aarch64-appimage": f"copyza-{v}-linux-aarch64.AppImage",
        "linux-aarch64-tar": f"copyza-{v}-linux-aarch64.tar.gz",
    }


def version_pacman(v):
    """0.9.0-beta.1 → 0.9.0beta1 (pacman: va antes que 0.9.0)."""
    nucleo, _, previa = v.partition("-")
    return nucleo + previa.replace(".", "")


def sha256(ruta):
    h = hashlib.sha256()
    with open(ruta, "rb") as f:
        for trozo in iter(lambda: f.read(1 << 20), b""):
            h.update(trozo)
    return h.hexdigest()


def notas(version):
    """La sección de `version` en CHANGELOG.md, sin su título."""
    texto = (REPO / "CHANGELOG.md").read_text(encoding="utf-8")
    m = re.search(
        rf"^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^## \[|^\[[^\]]+\]: |\Z)",
        texto,
        re.S | re.M,
    )
    if not m:
        return None
    return m.group(1).strip() + "\n"


def rellenar(plantilla, valores):
    texto = plantilla.read_text(encoding="utf-8")
    for k, v in valores.items():
        texto = texto.replace("{{" + k + "}}", v)
    resto = re.findall(r"\{\{[A-Z0-9_]+\}\}", texto)
    if resto:
        sys.exit(f"{plantilla}: sin rellenar {sorted(set(resto))}")
    return texto


def srcinfo(valores):
    """.SRCINFO del PKGBUILD de AUR (lo que daría makepkg --printsrcinfo)."""
    v, pv = valores["VERSION"], valores["VERSION_PACMAN"]
    url = "https://github.com/Pep3M/copyza"
    lineas = [
        "pkgbase = copyza-bin",
        "\tpkgdesc = Copiador de ficheros con integridad garantizada (ventana y línea de órdenes)",
        f"\tpkgver = {pv}",
        "\tpkgrel = 1",
        f"\turl = {url}",
        "\tarch = x86_64",
        "\tarch = aarch64",
        "\tlicense = GPL-3.0-or-later",
        "\tdepends = fontconfig",
        "\tdepends = gcc-libs",
        "\tdepends = glibc",
        "\tdepends = libxkbcommon",
        "\toptdepends = libxkbcommon-x11: ventana en X11",
        "\toptdepends = xdg-utils: abrir el navegador para informar de un fallo",
        "\tprovides = copyza",
        "\tconflicts = copyza",
        "\toptions = !strip",
        "\toptions = !debug",
    ]
    for arq in ("x86_64", "aarch64"):
        nombre = f"copyza-{v}-linux-{arq}.tar.gz"
        lineas.append(f"\tsource_{arq} = {nombre}::{url}/releases/download/v{v}/{nombre}")
        lineas.append(f"\tsha256sums_{arq} = {valores[f'SHA256_LINUX_{arq.upper()}_TAR']}")
    lineas += ["", "pkgname = copyza-bin", ""]
    return "\n".join(lineas)


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--version", required=True)
    p.add_argument("--artefactos", required=True, type=Path)
    p.add_argument("--salida", required=True, type=Path)
    p.add_argument("--commit", default="FALTA")
    p.add_argument("--fecha", default=datetime.date.today().isoformat())
    p.add_argument("--estricto", action="store_true")
    a = p.parse_args()

    v = a.version.removeprefix("v")
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", v):
        sys.exit(f"versión no válida: {v}")
    a.salida.mkdir(parents=True, exist_ok=True)

    # Todos los ficheros de la carpeta (también los .deb, .rpm y .flatpak,
    # que no van en el JSON) entran en SHA256SUMS.
    ficheros = sorted(f for f in a.artefactos.iterdir() if f.is_file())
    sumas = {f.name: sha256(f) for f in ficheros}
    (a.salida / "SHA256SUMS").write_text(
        "".join(f"{s}  {n}\n" for n, s in sumas.items()), encoding="utf-8"
    )

    faltan = []
    valores = {
        "VERSION": v,
        "VERSION_PACMAN": version_pacman(v),
        "FECHA": a.fecha,
        "ETIQUETA": f"v{v}",
        "COMMIT": a.commit,
    }
    manifiesto = {
        "version": v,
        "fecha": a.fecha,
        "notas": f"https://github.com/Pep3M/copyza/releases/tag/v{v}",
        "artefactos": {},
    }
    for clave, nombre in artefactos(v).items():
        marcador = "SHA256_" + clave.upper().replace("-", "_")
        if clave == "macos-dmg":
            marcador = "SHA256_MACOS_DMG"
        if nombre not in sumas:
            faltan.append(nombre)
            valores[marcador] = "FALTA"
            continue
        valores[marcador] = sumas[nombre]
        manifiesto["artefactos"][clave] = {
            "url": URL.format(version=v, nombre=nombre),
            "sha256": sumas[nombre],
            "tamano": (a.artefactos / nombre).stat().st_size,
        }
    if faltan:
        msg = "faltan artefactos: " + ", ".join(faltan)
        if a.estricto:
            sys.exit(msg)
        print("aviso: " + msg, file=sys.stderr)

    (a.salida / "copyza-actualizacion.json").write_text(
        json.dumps(manifiesto, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )

    plantillas = REPO / "empaquetado"
    destino = a.salida / "manifiestos"
    salidas = {
        "windows/winget/Pep3M.Copyza.yaml.plantilla": "winget/Pep3M.Copyza.yaml",
        "windows/winget/Pep3M.Copyza.installer.yaml.plantilla": "winget/Pep3M.Copyza.installer.yaml",
        "windows/winget/Pep3M.Copyza.locale.es-ES.yaml.plantilla": "winget/Pep3M.Copyza.locale.es-ES.yaml",
        "windows/scoop/copyza.json.plantilla": "scoop/copyza.json",
        "macos/homebrew/copyza.rb.plantilla": "homebrew/copyza.rb",
        "linux/aur/PKGBUILD.plantilla": "aur/PKGBUILD",
        "linux/flatpak/io.github.pep3m.copyza.yml": "flatpak/io.github.pep3m.copyza.yml",
    }
    for origen, dest in salidas.items():
        ruta = destino / dest
        ruta.parent.mkdir(parents=True, exist_ok=True)
        ruta.write_text(rellenar(plantillas / origen, valores), encoding="utf-8")
    (destino / "aur/.SRCINFO").write_text(srcinfo(valores), encoding="utf-8")
    json.loads((destino / "scoop/copyza.json").read_text(encoding="utf-8"))

    n = notas(v)
    if n is None:
        msg = f"CHANGELOG.md no tiene la sección [{v}]"
        if a.estricto:
            sys.exit(msg)
        print("aviso: " + msg, file=sys.stderr)
        n = f"Copyza {v}.\n"
    (a.salida / "notas.md").write_text(
        n + "\nSumas SHA-256 en `SHA256SUMS`. Cómo verificar: ver SECURITY.md.\n",
        encoding="utf-8",
    )
    print(f"hecho: {len(sumas)} artefactos, {len(manifiesto['artefactos'])} en el JSON")


if __name__ == "__main__":
    main()
