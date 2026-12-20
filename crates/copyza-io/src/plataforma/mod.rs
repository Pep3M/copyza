// SPDX-License-Identifier: GPL-3.0-or-later

//! Código específico de cada sistema. Solo `BackendBloqueante` y
//! `SistemaNativo` llaman a estos módulos; nada de aquí es público.
//! Qué llamada usar en cada caso: `docs/diseno/fase1.md` (§10).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
