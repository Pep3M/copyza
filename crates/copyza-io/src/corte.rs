//! Corte brusco del proceso, para las pruebas de integridad.

/// Termina el proceso en seco, como un `kill -9` o un corte de luz: sin
/// destructores, sin vaciar buffers y sin pasar por el manejador de pánicos.
///
/// En Unix se manda `SIGKILL` a sí mismo en lugar de `abort()`: `SIGABRT`
/// deja un volcado de memoria, y con `systemd-coredump` cada prueba de la
/// batería de integridad aparecía como un fallo del sistema (cientos de
/// avisos en el escritorio). `SIGKILL` no deja volcado y es el corte que se
/// quiere simular. En el resto de sistemas se usa `abort()`.
pub fn terminar_en_seco() -> ! {
    #[cfg(unix)]
    {
        // SAFETY: getpid no tiene precondiciones y kill con el pid propio y
        // una señal válida tampoco; SIGKILL no se puede capturar ni ignorar,
        // así que el proceso no vuelve de aquí.
        unsafe {
            libc::kill(libc::getpid(), libc::SIGKILL);
        }
    }
    std::process::abort()
}
