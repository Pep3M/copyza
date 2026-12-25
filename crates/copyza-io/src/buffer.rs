// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::ClaseDisco;

/// Presupuesto de búferes del proceso por defecto (`docs/diseno/fase6.md`
/// §10): lo que usa una copia grande sola (8 ejecutores y sus verificadores
/// con bloques de 1 MiB, o 2 de 4 MiB más la relectura sin caché con
/// bloques de 8 MiB). Con varias copias a la vez se reparte en lugar de
/// sumarse: diez copias de la ventana caben en la meta de 80 MB.
pub const PRESUPUESTO_BUFFERS: usize = 32 << 20;

/// Bloque mínimo al que se encoge un búfer por falta de presupuesto: con
/// menos, el número de llamadas al sistema empieza a notarse.
pub const BLOQUE_MINIMO: usize = 256 << 10;

/// Bytes en búferes vivos de todo el proceso.
static RESERVADO: AtomicUsize = AtomicUsize::new(0);
/// Presupuesto en vigor (ver [`fijar_presupuesto_buffers`]). En las pruebas
/// unitarias de este crate, sin tope: corren a la vez en el mismo proceso y
/// alguna comprueba el tamaño exacto de un búfer.
#[cfg(not(test))]
static PRESUPUESTO: AtomicUsize = AtomicUsize::new(PRESUPUESTO_BUFFERS);
#[cfg(test)]
static PRESUPUESTO: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Bytes en búferes ([`BufferAlineado`]) vivos ahora en el proceso.
pub fn memoria_en_buffers() -> usize {
    RESERVADO.load(Ordering::Relaxed)
}

/// Cambia el presupuesto de búferes del proceso (por defecto
/// [`PRESUPUESTO_BUFFERS`]). Es un tope blando: nadie espera por él, pero
/// pasado el tope los búferes nuevos salen más pequeños (hasta
/// [`BLOQUE_MINIMO`]) y los pools no se quedan los que les devuelven.
pub fn fijar_presupuesto_buffers(bytes: usize) {
    PRESUPUESTO.store(bytes, Ordering::Relaxed);
}

/// Tamaño de un búfer nuevo de `tamano` con el presupuesto como está: el
/// mismo si cabe; si no, la mitad, la cuarta parte… sin bajar de
/// [`BLOQUE_MINIMO`] ni perder la alineación. Nunca bloquea: un hilo que
/// espera un búfer teniendo otro (el lector adelantado) podría
/// interbloquearse.
fn tamano_con_presupuesto(tamano: usize, alineacion: usize) -> usize {
    encoger(
        tamano,
        alineacion,
        RESERVADO.load(Ordering::Relaxed),
        PRESUPUESTO.load(Ordering::Relaxed),
    )
}

/// [`tamano_con_presupuesto`] con lo reservado y el presupuesto dados.
fn encoger(tamano: usize, alineacion: usize, reservado: usize, presupuesto: usize) -> usize {
    let minimo = BLOQUE_MINIMO.max(alineacion).min(tamano);
    let mut t = tamano;
    while t > minimo && reservado.saturating_add(t) > presupuesto {
        let mitad = t / 2;
        if mitad < minimo || !mitad.is_multiple_of(alineacion.max(1)) {
            break;
        }
        t = mitad;
    }
    t
}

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
        RESERVADO.fetch_add(crudo.len(), Ordering::Relaxed);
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

impl Drop for BufferAlineado {
    fn drop(&mut self) {
        RESERVADO.fetch_sub(self.crudo.len(), Ordering::Relaxed);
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

    /// Toma un buffer (reutilizado o nuevo). Si el proceso ya pasó su
    /// presupuesto de búferes ([`fijar_presupuesto_buffers`]), el nuevo
    /// puede ser más pequeño que [`tamano`](Self::tamano): quien lo usa
    /// mira siempre su longitud.
    pub fn tomar(&mut self) -> BufferAlineado {
        self.libres.pop().unwrap_or_else(|| {
            BufferAlineado::nuevo(
                tamano_con_presupuesto(self.tamano, self.alineacion),
                self.alineacion,
            )
        })
    }

    /// Devuelve un buffer para reutilizarlo. Se suelta en lugar de
    /// guardarlo si es de otro tamaño (encogido por el presupuesto) o si el
    /// proceso está por encima del presupuesto.
    pub fn devolver(&mut self, buffer: BufferAlineado) {
        if buffer.len() == self.tamano
            && RESERVADO.load(Ordering::Relaxed) <= PRESUPUESTO.load(Ordering::Relaxed)
        {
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
    fn el_presupuesto_encoge_los_buffers_nuevos() {
        const M: usize = 1 << 20;
        // Cabe: tal cual.
        assert_eq!(encoger(M, 4096, 10 * M, 48 * M), M);
        assert_eq!(encoger(8 * M, 4096, 40 * M, 48 * M), 8 * M);
        // No cabe: a la mitad, a la cuarta parte…
        assert_eq!(encoger(8 * M, 4096, 44 * M, 48 * M), 4 * M);
        assert_eq!(encoger(4 * M, 4096, 47 * M, 48 * M), M);
        // …sin bajar del mínimo, aunque no quepa nada.
        assert_eq!(encoger(4 * M, 4096, 100 * M, 48 * M), BLOQUE_MINIMO);
        // Uno ya menor que el mínimo se queda como está.
        assert_eq!(encoger(64 << 10, 4096, 100 * M, 48 * M), 64 << 10);
        // Sin perder la alineación que pide la E/S sin caché.
        let t = encoger(3 * M, 1 << 20, 100 * M, 48 * M);
        assert!(t.is_multiple_of(1 << 20) && t <= 3 * M, "{t}");
    }

    #[test]
    fn la_cuenta_sigue_a_los_buffers_vivos() {
        // Otras pruebas reservan y sueltan a la vez: lo único seguro es que,
        // mientras este vive, la cuenta lo incluye.
        let b = BufferAlineado::nuevo(64 << 20, 4096);
        assert!(memoria_en_buffers() >= 64 << 20);
        drop(b);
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
