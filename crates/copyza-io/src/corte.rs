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
        // una señal válida tampoco. SIGKILL no se puede capturar ni ignorar.
        unsafe {
            libc::kill(libc::getpid(), libc::SIGKILL);
        }
        // En un proceso con varios hilos, `kill` puede volver antes de que
        // llegue la señal (en macOS pasa: la CI vio SIGABRT de vez en
        // cuando). Este hilo espera a que llegue en lugar de seguir hasta un
        // `abort()`.
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    #[cfg(not(unix))]
    std::process::abort()
}
