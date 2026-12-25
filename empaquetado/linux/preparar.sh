#!/usr/bin/env bash
# Prepara la carpeta del .tar.gz de Linux (fase7 §4) a partir de los binarios
# ya compilados, y de ella salen el .tar.gz, el .deb, el .rpm y el AppImage.
#
#   empaquetado/linux/preparar.sh VERSION ARQ BINARIOS SALIDA
#
# VERSION: SemVer («0.9.0-beta.1»). ARQ: x86_64 o aarch64. BINARIOS: carpeta
# con copyza y copyza-app. SALIDA: carpeta donde dejar los paquetes.
# Necesita nfpm (deb y rpm) y appimagetool (AppImage) en el PATH; sin ellos,
# los salta y lo dice.
set -euo pipefail

version="$1"; arq="$2"; binarios="$3"; salida="$4"
aqui="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$aqui/../.." && pwd)"
mkdir -p "$salida"
salida="$(cd "$salida" && pwd)"

nombre="copyza-$version-linux-$arq"
trabajo="$(mktemp -d)"
trap 'rm -rf "$trabajo"' EXIT
raiz="$trabajo/$nombre"

# --- La carpeta del .tar.gz ---
install -Dm755 "$binarios/copyza" "$raiz/copyza"
install -Dm755 "$binarios/copyza-app" "$raiz/copyza-app"
install -Dm644 "$repo/LICENSE" "$raiz/LICENSE"
install -Dm644 "$repo/README.md" "$raiz/README.md"
install -Dm644 "$repo/CHANGELOG.md" "$raiz/CHANGELOG.md"
# Suelta: Copyza se actualiza sola, si se activa (fase7 §5.3).
printf 'suelta\n' > "$raiz/copyza-instalacion"
install -Dm644 "$aqui/io.github.pep3m.copyza.desktop" "$raiz/share/applications/io.github.pep3m.copyza.desktop"
install -Dm644 "$aqui/io.github.pep3m.copyza.metainfo.xml" "$raiz/share/metainfo/io.github.pep3m.copyza.metainfo.xml"
install -Dm644 "$repo/empaquetado/icono/copyza.svg" "$raiz/share/icons/hicolor/scalable/apps/io.github.pep3m.copyza.svg"
install -Dm644 "$repo/empaquetado/icono/copyza-512.png" "$raiz/share/icons/hicolor/512x512/apps/io.github.pep3m.copyza.png"
mkdir -p "$raiz/share/copyza"
printf 'gestionada el gestor de paquetes (apt, dnf o pacman)\n' > "$raiz/share/copyza/copyza-instalacion-paquete"
"$raiz/copyza" distribucion man "$raiz/share/man/man1"
gzip -9n "$raiz"/share/man/man1/*.1

tar -C "$trabajo" -czf "$salida/$nombre.tar.gz" "$nombre"
echo "hecho: $nombre.tar.gz"

# --- .deb y .rpm ---
if command -v nfpm >/dev/null; then
    case "$arq" in
        x86_64) deb_arq=amd64 ;;
        aarch64) deb_arq=arm64 ;;
        *) echo "arquitectura desconocida: $arq" >&2; exit 1 ;;
    esac
    export COPYZA_VERSION="$version" COPYZA_ARCH="$deb_arq"
    # Desde la carpeta del .tar.gz: las rutas de nfpm.yaml son relativas.
    (cd "$raiz" && nfpm package --config "$aqui/nfpm.yaml" --packager deb --target "$salida/")
    (cd "$raiz" && nfpm package --config "$aqui/nfpm.yaml" --packager rpm --target "$salida/")
else
    echo "sin nfpm: no se hacen el .deb ni el .rpm" >&2
fi

# --- AppImage ---
if command -v appimagetool >/dev/null; then
    appdir="$trabajo/Copyza.AppDir"
    install -Dm755 "$raiz/copyza" "$appdir/usr/bin/copyza"
    install -Dm755 "$raiz/copyza-app" "$appdir/usr/bin/copyza-app"
    install -Dm755 "$aqui/AppRun" "$appdir/AppRun"
    cp -r "$raiz/share" "$appdir/usr/share"
    rm -rf "$appdir/usr/share/copyza"
    cp "$aqui/io.github.pep3m.copyza.desktop" "$appdir/"
    cp "$repo/empaquetado/icono/copyza.svg" "$appdir/io.github.pep3m.copyza.svg"
    ln -s io.github.pep3m.copyza.svg "$appdir/.DirIcon"
    # Sin información de actualización de AppImage: Copyza se actualiza con
    # su propio JSON firmado (fase7 §5).
    ARCH="$arq" appimagetool --no-appstream "$appdir" "$salida/$nombre.AppImage"
else
    echo "sin appimagetool: no se hace el AppImage" >&2
fi
