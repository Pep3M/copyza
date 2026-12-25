// SPDX-License-Identifier: GPL-3.0-or-later

//! El formato `CF_HDROP` del portapapeles de Windows (una estructura
//! `DROPFILES` seguida de los nombres terminados en cero y un cero final),
//! leído y escrito sin llamar a Windows para poder probarlo en cualquier
//! sistema. Los nombres van en UTF-16 sin validar, como las rutas de Windows.

/// Tamaño de `DROPFILES`: `pFiles` (u32), `pt` (dos i32), `fNC` y `fWide`.
pub const TAMANO_CABECERA: usize = 20;

/// Los nombres de un bloque `CF_HDROP`, o `None` si está mal formado. Si
/// viene en ANSI (`fWide` = 0, ya casi nunca), solo se aceptan nombres ASCII.
pub fn leer(datos: &[u8]) -> Option<Vec<Vec<u16>>> {
    let u32_en = |i: usize| -> Option<u32> {
        let b = datos.get(i..i + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let inicio = usize::try_from(u32_en(0)?).ok()?;
    let ancho = u32_en(16)? != 0;
    if inicio < TAMANO_CABECERA || inicio > datos.len() {
        return None;
    }
    let lista = &datos[inicio..];
    let mut nombres = Vec::new();
    let mut actual: Vec<u16> = Vec::new();
    if ancho {
        for par in lista.as_chunks::<2>().0 {
            let c = u16::from_le_bytes(*par);
            if c != 0 {
                actual.push(c);
            } else if actual.is_empty() {
                return Some(nombres); // el doble cero del final
            } else {
                nombres.push(std::mem::take(&mut actual));
            }
        }
    } else {
        for &b in lista {
            if b != 0 {
                if !b.is_ascii() {
                    return None;
                }
                actual.push(u16::from(b));
            } else if actual.is_empty() {
                return Some(nombres);
            } else {
                nombres.push(std::mem::take(&mut actual));
            }
        }
    }
    // Sin el cero final: cortado.
    None
}

/// Un bloque `CF_HDROP` en UTF-16 con estos nombres (que no pueden tener
/// ceros).
pub fn construir(nombres: &[Vec<u16>]) -> Vec<u8> {
    let mut v = Vec::with_capacity(
        TAMANO_CABECERA + 2 + nombres.iter().map(|n| 2 * (n.len() + 1)).sum::<usize>(),
    );
    v.extend_from_slice(&(TAMANO_CABECERA as u32).to_le_bytes()); // pFiles
    v.extend_from_slice(&[0; 8]); // pt
    v.extend_from_slice(&0u32.to_le_bytes()); // fNC
    v.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for n in nombres {
        for c in n.iter().filter(|&&c| c != 0) {
            v.extend_from_slice(&c.to_le_bytes());
        }
        v.extend_from_slice(&[0, 0]);
    }
    v.extend_from_slice(&[0, 0]);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ancho(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn ida_y_vuelta() {
        let nombres = vec![
            ancho(r"C:\Fotos\año 2026"),
            ancho(r"D:\ñ\😀.txt"),
            vec![0xD800, 0x41], // suplente suelto: una ruta de Windows lo admite
        ];
        assert_eq!(leer(&construir(&nombres)), Some(nombres));
        assert_eq!(leer(&construir(&[])), Some(vec![]));
    }

    #[test]
    fn ansi() {
        let mut v = construir(&[]);
        v.truncate(TAMANO_CABECERA);
        v[16] = 0; // fWide = 0
        v.extend_from_slice(b"C:\\a\0C:\\b\0\0");
        assert_eq!(leer(&v), Some(vec![ancho(r"C:\a"), ancho(r"C:\b")]));
        let ultimo = v.len() - 4;
        v[ultimo] = 0xE9; // «é» en ANSI: no se adivina la página de códigos
        assert_eq!(leer(&v), None);
    }

    #[test]
    fn mal_formados() {
        assert_eq!(leer(&[]), None);
        assert_eq!(leer(&[0; 19]), None);
        let mut cortado = construir(&[ancho("C:\\x")]);
        cortado.truncate(cortado.len() - 2);
        assert_eq!(leer(&cortado), None);
        let mut fuera = construir(&[ancho("C:\\x")]);
        fuera[0] = 200; // pFiles más allá del final
        assert_eq!(leer(&fuera), None);
        let mut dentro = construir(&[ancho("C:\\x")]);
        dentro[0] = 4; // pFiles dentro de la cabecera
        assert_eq!(leer(&dentro), None);
    }
}
