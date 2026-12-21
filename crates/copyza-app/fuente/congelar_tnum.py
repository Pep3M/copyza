"""Crea «Copyza Sans»: Inter 4.1 (SIL OFL 1.1) con las cifras tabulares (tnum)
fijadas por defecto y recortada a latín (Latin-1, Latin Extended-A y la
puntuación tipográfica).

Hace falta porque Slint 1.19 no permite activar rasgos OpenType como `tnum`
desde .slint: es la única manera de que los números no bailen al cambiar.
La familia cambia de nombre porque la fuente está modificada (la OFL lo pide
para los nombres reservados; Inter no tiene, pero así no se confunde con la
original si el sistema también tiene Inter instalada).

Uso (requiere fontTools):

    python3 congelar_tnum.py RUTA/Inter-4.1.zip

Inter-4.1.zip es el de https://github.com/rsms/inter/releases/tag/v4.1
(sha256 9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e).
Escribe CopyzaSans-Regular.ttf y CopyzaSans-SemiBold.ttf junto a este script.
"""
import hashlib
import io
import os
import sys
import zipfile

from fontTools import subset
from fontTools.ttLib import TTFont

SHA256 = "9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e"
FAMILIA = "Copyza Sans"
PESOS = {
    # fichero dentro del zip → (estilo, fichero de salida)
    "extras/ttf/Inter-Regular.ttf": ("Regular", "CopyzaSans-Regular.ttf"),
    "extras/ttf/Inter-SemiBold.ttf": ("SemiBold", "CopyzaSans-SemiBold.ttf"),
}
UNICODES = (
    list(range(0x20, 0x7F))  # ASCII
    + list(range(0xA0, 0x180))  # Latin-1 y Latin Extended-A
    + [
        0x2009,  # espacio fino
        0x2013, 0x2014,  # guiones
        0x2018, 0x2019, 0x201C, 0x201D,  # comillas
        0x2022,  # viñeta
        0x2026,  # puntos suspensivos
        0x202F,  # espacio fino de no separación (miles en español)
        0x2212,  # signo menos
        0x2190, 0x2191, 0x2192, 0x2193,  # flechas
        0x2715,  # aspa
        0x25B4, 0x25B8, 0x25BE, 0x25C2,  # triángulos de desplegar
    ]
)
CIFRAS = [ord(c) for c in "0123456789"]


def congelar(datos: bytes, estilo: str) -> TTFont:
    f = TTFont(io.BytesIO(datos))
    # Sustituciones de tnum: cifra proporcional → tabular.
    gsub = f["GSUB"].table
    indices = [
        i
        for fr in gsub.FeatureList.FeatureRecord
        if fr.FeatureTag == "tnum"
        for i in fr.Feature.LookupListIndex
    ]
    sust = {}
    for i in indices:
        for st in gsub.LookupList.Lookup[i].SubTable:
            st = getattr(st, "ExtSubTable", st)
            sust.update(getattr(st, "mapping", {}))
    for tabla in f["cmap"].tables:
        for cp, g in list(tabla.cmap.items()):
            if g in sust:
                tabla.cmap[cp] = sust[g]
    completo = f"{FAMILIA} {estilo}" if estilo != "Regular" else FAMILIA
    postscript = f"{FAMILIA.replace(' ', '')}-{estilo}"
    nombres = f["name"]
    for n in list(nombres.names):
        if n.nameID in (1, 16, 21):
            n.string = FAMILIA
        elif n.nameID in (2, 17, 22):
            n.string = estilo
        elif n.nameID == 4:
            n.string = completo
        elif n.nameID == 6:
            n.string = postscript
        elif n.nameID == 3:
            n.string = f"{postscript};Inter 4.1;tnum"
    # Recorte a latín, conservando el resto de rasgos (kern, etc.).
    opciones = subset.Options()
    opciones.layout_features = ["*"]
    opciones.name_IDs = ["*"]
    opciones.notdef_outline = True
    s = subset.Subsetter(opciones)
    s.populate(unicodes=UNICODES)
    s.subset(f)
    # Comprobación: todas las cifras con el mismo avance.
    cmap = f.getBestCmap()
    avances = {f["hmtx"][cmap[c]][0] for c in CIFRAS}
    if len(avances) != 1:
        sys.exit(f"{estilo}: las cifras no quedaron tabulares: {sorted(avances)}")
    print(f"{estilo}: {len(sust)} cifras sustituidas, avance {avances.pop()}")
    return f


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with open(sys.argv[1], "rb") as z:
        datos_zip = z.read()
    if hashlib.sha256(datos_zip).hexdigest() != SHA256:
        sys.exit("el zip no es el de Inter 4.1 (sha256 distinto)")
    destino = os.path.dirname(os.path.abspath(__file__))
    with zipfile.ZipFile(io.BytesIO(datos_zip)) as zf:
        for dentro, (estilo, salida) in PESOS.items():
            fuente = congelar(zf.read(dentro), estilo)
            ruta = os.path.join(destino, salida)
            fuente.save(ruta)
            print("escrito", salida, os.path.getsize(ruta), "bytes")


if __name__ == "__main__":
    main()
