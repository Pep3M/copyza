// SPDX-License-Identifier: GPL-3.0-or-later

use crate::ClaseDisco;

/// Tamaño por defecto de cada buffer de lectura y escritura: 1 MiB, el que se
/// usó en el spike de E/S.
pub const TAMANO_BUFFER: usize = 1 << 20;

/// Tamaño de bloque (cada lectura y escritura del flujo) para un disco de
/// `clase` (`docs/diseno/fase2.md` §3.6): 1 MiB en NVMe y SSD, que no ganan
/// nada con más; 4 MiB en HDD y USB, para que cada búsqueda o cada orden USB
/// mueva más datos; 8 MiB en red, para cubrir la latencia de ida y vuelta.
/// Memoria y desconocido, 1 MiB.
pub fn tamano_bloque(clase: ClaseDisco) -> usize {
    match clase {
        ClaseDisco::Hdd | ClaseDisco::Usb => 4 << 20,
        ClaseDisco::Red => 8 << 20,
        _ => TAMANO_BUFFER,
    }
}

/// Tamaño de bloque para copiar entre discos de dos clases: el mayor de los
/// dos (manda el disco más lento).
pub fn tamano_bloque_entre(origen: ClaseDisco, destino: ClaseDisco) -> usize {
    tamano_bloque(origen).max(tamano_bloque(destino))
}

/// Buffer con la dirección inicial alineada, como exige la E/S sin caché
/// (`O_DIRECT`, `FILE_FLAG_NO_BUFFERING`). Código seguro: reserva un poco de
/// más y se queda con la parte alineada.
pub struct BufferAlineado {
    crudo: Vec<u8>,
    desplazamiento: usize,
    longitud: usize,
}

impl BufferAlineado {
    /// Buffer de `longitud` bytes alineado a `alineacion` (potencia de dos).
    pub fn nuevo(longitud: usize, alineacion: usize) -> Self {
        let alineacion = alineacion.max(1).next_power_of_two();
        let crudo = vec![0u8; longitud + alineacion];
        let desplazamiento = crudo.as_ptr().align_offset(alineacion);
        Self {
            crudo,
            desplazamiento,
            longitud,
        }
    }

    /// Longitud útil.
    pub fn len(&self) -> usize {
        self.longitud
    }

    /// `true` si la longitud útil es cero.
    pub fn is_empty(&self) -> bool {
        self.longitud == 0
    }

    /// Vista de solo lectura.
    pub fn como_slice(&self) -> &[u8] {
        &self.crudo[self.desplazamiento..self.desplazamiento + self.longitud]
    }

    /// Vista mutable.
    pub fn como_slice_mut(&mut self) -> &mut [u8] {
        &mut self.crudo[self.desplazamiento..self.desplazamiento + self.longitud]
    }
}

/// Buffers reutilizables de un hilo del pool. Cada hilo tiene el suyo, así que
/// no hay cerrojos: el motor crea uno por hilo y se lo pasa al backend en cada
/// lote.
pub struct PoolDeBuffers {
    libres: Vec<BufferAlineado>,
    tamano: usize,
    alineacion: usize,
    /// Pool de otro tamaño o alineación para lecturas que lo piden (la
    /// relectura sin caché, con bloques mayores): se guarda para no
    /// reservar buffers nuevos en cada fichero.
    secundario: Option<Box<PoolDeBuffers>>,
}

impl PoolDeBuffers {
    /// Pool vacío que crea buffers de `tamano` bytes alineados a `alineacion`
    /// según se pidan.
    pub fn nuevo(tamano: usize, alineacion: usize) -> Self {
        Self {
            libres: Vec::new(),
            tamano,
            alineacion,
            secundario: None,
        }
    }

    /// Pool de buffers de `tamano` bytes alineados a `alineacion`: este
    /// mismo si coincide; si no, uno secundario que se conserva mientras se
    /// siga pidiendo igual.
    pub(crate) fn de_tamano(&mut self, tamano: usize, alineacion: usize) -> &mut PoolDeBuffers {
        if self.tamano == tamano && self.alineacion == alineacion {
            return self;
        }
        let sirve = self
            .secundario
            .as_ref()
            .is_some_and(|p| p.tamano == tamano && p.alineacion == alineacion);
        if !sirve {
            self.secundario = Some(Box::new(Self::nuevo(tamano, alineacion)));
        }
        match &mut self.secundario {
            Some(p) => p,
            None => unreachable!("se acaba de crear"),
        }
    }

    /// Pool con el bloque de [`tamano_bloque_entre`] para copiar entre esas
    /// clases de disco, alineado a 4 KiB. Lo crea el coordinador para cada
    /// grupo de ejecutores (paquete D).
    pub fn para_clases(origen: ClaseDisco, destino: ClaseDisco) -> Self {
        Self::nuevo(tamano_bloque_entre(origen, destino), 4096)
    }

    /// Toma un buffer (reutilizado o nuevo).
    pub fn tomar(&mut self) -> BufferAlineado {
        self.libres
            .pop()
            .unwrap_or_else(|| BufferAlineado::nuevo(self.tamano, self.alineacion))
    }

    /// Devuelve un buffer para reutilizarlo.
    pub fn devolver(&mut self, buffer: BufferAlineado) {
        if buffer.len() == self.tamano {
            self.libres.push(buffer);
        }
    }

    /// Tamaño de cada buffer.
    pub fn tamano(&self) -> usize {
        self.tamano
    }

    /// Alineación de cada buffer.
    pub fn alineacion(&self) -> usize {
        self.alineacion
    }
}

impl Default for PoolDeBuffers {
    fn default() -> Self {
        Self::nuevo(TAMANO_BUFFER, 4096)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bloque_por_clase() {
        assert_eq!(tamano_bloque(ClaseDisco::Nvme), 1 << 20);
        assert_eq!(tamano_bloque(ClaseDisco::Ssd), 1 << 20);
        assert_eq!(tamano_bloque(ClaseDisco::Hdd), 4 << 20);
        assert_eq!(tamano_bloque(ClaseDisco::Usb), 4 << 20);
        assert_eq!(tamano_bloque(ClaseDisco::Red), 8 << 20);
        assert_eq!(tamano_bloque(ClaseDisco::Memoria), 1 << 20);
        assert_eq!(tamano_bloque(ClaseDisco::Desconocido), 1 << 20);
        assert_eq!(
            tamano_bloque_entre(ClaseDisco::Nvme, ClaseDisco::Usb),
            4 << 20
        );
        assert_eq!(
            tamano_bloque_entre(ClaseDisco::Red, ClaseDisco::Hdd),
            8 << 20
        );
        let pool = PoolDeBuffers::para_clases(ClaseDisco::Nvme, ClaseDisco::Hdd);
        assert_eq!(pool.tamano(), 4 << 20);
        assert_eq!(pool.alineacion(), 4096);
    }

    #[test]
    fn el_pool_secundario_se_conserva() {
        let mut pool = PoolDeBuffers::default();
        assert_eq!(pool.de_tamano(1 << 20, 4096).tamano(), 1 << 20);
        assert!(pool.secundario.is_none());
        let b = pool.de_tamano(8 << 20, 4096).tomar();
        assert_eq!(b.len(), 8 << 20);
        pool.de_tamano(8 << 20, 4096).devolver(b);
        assert_eq!(pool.de_tamano(8 << 20, 4096).libres.len(), 1);
        // Otro tamaño lo sustituye.
        assert_eq!(pool.de_tamano(2 << 20, 512).libres.len(), 0);
    }
}
