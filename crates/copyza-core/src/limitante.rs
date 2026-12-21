// SPDX-License-Identifier: GPL-3.0-or-later

//! Qué limita la copia (`docs/diseno/fase3.md`, §3.2): una heurística
//! provisional sobre contadores de tiempo por etapa. La Fase 6 la sustituirá
//! por la detección del cuello de botella del optimizador, con el mismo campo
//! `limita` del evento `progreso`.

use serde::{Deserialize, Serialize};

/// Lo que más frena la copia ahora mismo. La interfaz compone la frase en su
/// idioma desde el código (nunca desde un texto en español).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Limitante {
    /// El escáner no ha terminado y los ejecutores esperan trabajo: «Aún se
    /// están listando los ficheros».
    Escaneo,
    /// Los ejecutores pasan la mayor parte del tiempo leyendo: «El disco de
    /// origen».
    DiscoOrigen,
    /// La mayor parte, escribiendo o sincronizando: «El disco de destino».
    DiscoDestino,
    /// La mayor parte, calculando el hash: «La CPU (cálculo del hash)».
    Cpu,
    /// Cola de verificación llena y verificadores ocupados: «La verificación
    /// del destino».
    Verificacion,
    /// Muchos ficheros por segundo y tamaño medio pequeño, con el tiempo en
    /// metadatos (crear, renombrar, sincronizar): «Muchos ficheros pequeños:
    /// manda el sistema de ficheros».
    PorFichero,
    /// La espera al limitador de velocidad domina: «El límite de velocidad
    /// que pusiste».
    Limite,
    /// La espera del modo discreto domina: «Modo discreto: otro programa usa
    /// el disco».
    Discreto,
    /// La tarea espera el disco de otra copia (estado `en_cola`): «Otra copia
    /// usa el mismo disco».
    EnCola,
}
