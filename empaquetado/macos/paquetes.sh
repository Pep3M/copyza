#!/usr/bin/env bash
# Copyza.app universal y su DMG (fase7 §3). Lo lanza release.yml en un Mac.
#
#   empaquetado/macos/paquetes.sh VERSION BIN_X86_64 BIN_AARCH64 SALIDA
#
# BIN_*: carpetas con copyza y copyza-app de cada arquitectura. Con
# APPLE_IDENTIDAD (un «Developer ID Application: …» ya en el llavero) firma
# con el runtime endurecido; sin ella, firma ad hoc (arm64 no ejecuta nada
# sin firmar). Con APPLE_ID, APPLE_EQUIPO y APPLE_CLAVE_APP, además notariza
# y grapa el DMG. Sin esas variables, el DMG funciona pero Gatekeeper avisa
# la primera vez (clic derecho → Abrir).
set -euo pipefail

version="$1"; x86="$2"; arm="$3"; salida="$4"
aqui="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$aqui/../.." && pwd)"
mkdir -p "$salida"
salida="$(cd "$salida" && pwd)"
trabajo="$(mktemp -d)"
trap 'rm -rf "$trabajo"' EXIT

app="$trabajo/dmg/Copyza.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
for b in copyza copyza-app; do
    lipo -create "$x86/$b" "$arm/$b" -output "$app/Contents/MacOS/$b"
    chmod 755 "$app/Contents/MacOS/$b"
done
lipo -archs "$app/Contents/MacOS/copyza-app"
# El Info.plist de la Fase 4 (soltar sobre el icono), con el icono.
"$app/Contents/MacOS/copyza" distribucion info-plist "$version" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
cp "$repo/empaquetado/icono/copyza.icns" "$app/Contents/Resources/Copyza.icns"
printf 'macos-app\n' > "$app/Contents/Resources/copyza-instalacion"
cp "$repo/LICENSE" "$app/Contents/Resources/LICENSE"

if [ -n "${APPLE_IDENTIDAD:-}" ]; then
    # De dentro afuera: el ejecutable auxiliar y después el paquete.
    codesign --force --timestamp --options runtime --sign "$APPLE_IDENTIDAD" "$app/Contents/MacOS/copyza"
    codesign --force --timestamp --options runtime --sign "$APPLE_IDENTIDAD" "$app"
else
    echo "sin APPLE_IDENTIDAD: firma ad hoc (Gatekeeper avisará)" >&2
    codesign --force --deep --sign - "$app"
fi
codesign --verify --deep --strict --verbose=2 "$app"

ln -s /Applications "$trabajo/dmg/Aplicaciones"
dmg="$salida/copyza-$version-macos-universal.dmg"
rm -f "$dmg"
hdiutil create -volname "Copyza $version" -srcfolder "$trabajo/dmg" -ov -format UDZO "$dmg"

if [ -n "${APPLE_IDENTIDAD:-}" ]; then
    codesign --force --timestamp --sign "$APPLE_IDENTIDAD" "$dmg"
    if [ -n "${APPLE_ID:-}" ] && [ -n "${APPLE_EQUIPO:-}" ] && [ -n "${APPLE_CLAVE_APP:-}" ]; then
        xcrun notarytool submit "$dmg" --apple-id "$APPLE_ID" --team-id "$APPLE_EQUIPO" \
            --password "$APPLE_CLAVE_APP" --wait
        xcrun stapler staple "$dmg"
    else
        echo "sin APPLE_ID/APPLE_EQUIPO/APPLE_CLAVE_APP: firmado pero sin notarizar" >&2
    fi
fi
echo "hecho: $(basename "$dmg")"
