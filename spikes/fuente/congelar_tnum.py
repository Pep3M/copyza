"""Crea «Copyza Spike Sans»: Adwaita Sans (OFL 1.1, derivada de Inter) con las
cifras tabulares (tnum) fijadas por defecto y recortada a latín.

Hace falta porque Slint 1.19 no permite activar rasgos OpenType como `tnum`
desde .slint. Las dos ventanas usan este mismo fichero para que el diseño sea
idéntico. Uso: python3 congelar_tnum.py  (requiere fontTools)
"""
from fontTools.ttLib import TTFont
from fontTools import subset

ORIGEN = "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf"
DESTINO = "CopyzaSpikeSans.ttf"
NOMBRE = "Copyza Spike Sans"

f = TTFont(ORIGEN)
gsub = f["GSUB"].table
indices = [i for fr in gsub.FeatureList.FeatureRecord if fr.FeatureTag == "tnum"
           for i in fr.Feature.LookupListIndex]
sust = {}
for i in indices:
    for st in gsub.LookupList.Lookup[i].SubTable:
        st = getattr(st, "ExtSubTable", st)
        sust.update(getattr(st, "mapping", {}))
for tabla in f["cmap"].tables:
    for cp, g in list(tabla.cmap.items()):
        if g in sust:
            tabla.cmap[cp] = sust[g]
for n in f["name"].names:
    if n.nameID in (1, 4, 16, 21):
        n.string = NOMBRE
    elif n.nameID == 6:
        n.string = NOMBRE.replace(" ", "")
f.save(DESTINO)

opciones = subset.Options()
opciones.layout_features = ["*"]
opciones.name_IDs = ["*"]
opciones.notdef_outline = True
s = subset.Subsetter(opciones)
s.populate(unicodes=list(range(0x20, 0x7F)) + list(range(0xA0, 0x180))
           + [0x2013, 0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x2026, 0x202F, 0x2212, 0x2190, 0x2192, 0x25B8, 0x25BE])
fuente = TTFont(DESTINO)
s.subset(fuente)
fuente.save(DESTINO)
print("escrito", DESTINO, "con", len(sust), "cifras sustituidas")
