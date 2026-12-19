# Spike de interfaz: Tauri 2

La misma ventana que `../gui-slint`, con Tauri 2.13.1 y un frontend de HTML, CSS y JS plano (`ui/index.html`, sin framework ni bundler). El simulador emite un evento `progreso` cada 50 ms desde un hilo de Rust. En Linux usa WebKitGTK 4.1. Resultados en [docs/investigacion/05-spike-interfaz.md](../../docs/investigacion/05-spike-interfaz.md).

## Ejecutar

No hace falta la CLI de Tauri ni Node: la característica `custom-protocol` embebe `ui/` en el binario.

```sh
CARGO_BUILD_JOBS=4 cargo build --release
./target/release/spike-gui-tauri
```

Dependencias del sistema en Linux: `webkit2gtk-4.1`, `gtk3`, `libsoup3`.

## Medir

Mismas variables de entorno que el spike de Slint (`SPIKE_SALIR_TRAS_FOTOGRAMA`, `SPIKE_PAUSADO`, `SPIKE_DETALLE`, `SPIKE_SALIR_TRAS_MS`). El primer fotograma lo marca la página con dos `requestAnimationFrame` tras cargar la fuente; también se imprime cuándo lo recibe Rust (`PRIMER_FOTOGRAMA_RECIBIDO`).

Con los dos spikes compilados: `python3 ../medir.py --salida resultados.json`.
