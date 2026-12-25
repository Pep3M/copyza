// SPDX-License-Identifier: GPL-3.0-or-later

//! Diario de una subida a la nube: un redb por orden (mismos orígenes y
//! mismo destino), en la carpeta de los diarios del motor (`nube/`).
//!
//! | Tabla      | Clave                     | Valor                         |
//! |------------|---------------------------|-------------------------------|
//! | `ficheros` | clave del objeto          | JSON de [`EstadoFichero`]     |
//! | `partes`   | (id de la subida, número) | JSON de [`ParteAnotada`]      |
//!
//! Cada parte se anota **después** de que el servidor la confirme, con
//! durabilidad inmediata: tras un corte, lo anotado está en el servidor (o
//! la subida caducó, y entonces se empieza de nuevo). No guarda nada de las
//! credenciales.

use std::path::Path;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::cliente::Parte;

const FICHEROS: TableDefinition<'_, &str, &str> = TableDefinition::new("ficheros");
const PARTES: TableDefinition<'_, (&str, u32), &str> = TableDefinition::new("partes");

/// Cómo va un fichero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "estado", rename_all = "snake_case")]
pub enum Estado {
    /// Subida por partes abierta.
    Subiendo {
        /// Identificador de la subida.
        id: String,
        /// Tamaño de cada parte.
        tam_parte: u64,
    },
    /// Subido y verificado.
    Hecho {
        /// SHA-256 que guardó el servidor (o el calculado, si no da).
        sha256: String,
    },
}

/// Un fichero del diario: de qué origen, con qué firma y cómo va.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EstadoFichero {
    /// Ruta del origen.
    pub origen: String,
    /// Tamaño al empezar.
    pub tamano: u64,
    /// Fecha de modificación al empezar (ns desde 1970).
    pub modificado_ns: i128,
    /// Cómo va.
    #[serde(flatten)]
    pub estado: Estado,
}

/// Una parte anotada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParteAnotada {
    /// ETag.
    pub etag: String,
    /// SHA-256 en base64.
    pub sha256: String,
}

/// El diario.
pub struct DiarioNube {
    bd: redb::Database,
}

fn mal<E: std::fmt::Display>(e: E) -> Error {
    Error::Diario(e.to_string())
}

impl DiarioNube {
    /// Abre (o crea) el diario de `ruta`.
    pub fn abrir(ruta: &Path) -> Result<Self, Error> {
        if let Some(c) = ruta.parent() {
            std::fs::create_dir_all(c).map_err(|e| Error::io(c, e))?;
        }
        let bd = redb::Database::create(ruta).map_err(mal)?;
        let tx = bd.begin_write().map_err(mal)?;
        tx.open_table(FICHEROS).map_err(mal)?;
        tx.open_table(PARTES).map_err(mal)?;
        tx.commit().map_err(mal)?;
        Ok(Self { bd })
    }

    /// El estado de un objeto.
    pub fn fichero(&self, clave: &str) -> Result<Option<EstadoFichero>, Error> {
        let tx = self.bd.begin_read().map_err(mal)?;
        let t = tx.open_table(FICHEROS).map_err(mal)?;
        match t.get(clave).map_err(mal)? {
            Some(v) => serde_json::from_str(v.value()).map(Some).map_err(mal),
            None => Ok(None),
        }
    }

    /// Anota el estado de un objeto.
    pub fn anotar_fichero(&self, clave: &str, e: &EstadoFichero) -> Result<(), Error> {
        let j = serde_json::to_string(e).map_err(mal)?;
        let mut tx = self.bd.begin_write().map_err(mal)?;
        tx.set_durability(redb::Durability::Immediate)
            .map_err(mal)?;
        {
            let mut t = tx.open_table(FICHEROS).map_err(mal)?;
            t.insert(clave, j.as_str()).map_err(mal)?;
        }
        tx.commit().map_err(mal)
    }

    /// Olvida un objeto.
    pub fn olvidar_fichero(&self, clave: &str) -> Result<(), Error> {
        let mut tx = self.bd.begin_write().map_err(mal)?;
        tx.set_durability(redb::Durability::Immediate)
            .map_err(mal)?;
        {
            let mut t = tx.open_table(FICHEROS).map_err(mal)?;
            t.remove(clave).map_err(mal)?;
        }
        tx.commit().map_err(mal)
    }

    /// Las partes anotadas de una subida, por número.
    pub fn partes(&self, id: &str) -> Result<Vec<Parte>, Error> {
        let tx = self.bd.begin_read().map_err(mal)?;
        let t = tx.open_table(PARTES).map_err(mal)?;
        let mut r = Vec::new();
        for x in t.range((id, 0u32)..=(id, u32::MAX)).map_err(mal)? {
            let (k, v) = x.map_err(mal)?;
            let p: ParteAnotada = serde_json::from_str(v.value()).map_err(mal)?;
            r.push(Parte {
                numero: k.value().1,
                etag: p.etag,
                sha256: p.sha256,
            });
        }
        Ok(r)
    }

    /// Anota una parte confirmada por el servidor.
    pub fn anotar_parte(&self, id: &str, p: &Parte) -> Result<(), Error> {
        let j = serde_json::to_string(&ParteAnotada {
            etag: p.etag.clone(),
            sha256: p.sha256.clone(),
        })
        .map_err(mal)?;
        let mut tx = self.bd.begin_write().map_err(mal)?;
        tx.set_durability(redb::Durability::Immediate)
            .map_err(mal)?;
        {
            let mut t = tx.open_table(PARTES).map_err(mal)?;
            t.insert((id, p.numero), j.as_str()).map_err(mal)?;
        }
        tx.commit().map_err(mal)
    }

    /// Olvida las partes de una subida.
    pub fn olvidar_partes(&self, id: &str) -> Result<(), Error> {
        let tx = self.bd.begin_write().map_err(mal)?;
        {
            let mut t = tx.open_table(PARTES).map_err(mal)?;
            t.retain_in((id, 0u32)..=(id, u32::MAX), |_, _| false)
                .map_err(mal)?;
        }
        tx.commit().map_err(mal)
    }
}
