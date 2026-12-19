# Spike de interfaz: Slint

Ventana de copia de nivel 1 (barra, porcentaje, velocidad, ficheros x de y, fichero actual, tiempo restante, pausa y cancelar) con desplegable al nivel 2 (gráfico de velocidad), alimentada por un simulador que emite un evento cada 50 ms desde otro hilo. Slint 1.19.1, backend winit y renderizador FemtoVG (OpenGL). Resultados en [docs/investigacion/05-spike-interfaz.md](../../docs/investigacion/05-spike-interfaz.md).

## Ejecutar

```sh
CARGO_BUILD_JOBS=4 cargo build --release
./target/release/spike-gui-slint
```

## Medir

La app acepta estas variables de entorno (las usa `../medir.py`):

- `SPIKE_SALIR_TRAS_FOTOGRAMA=1`: imprime `PRIMER_FOTOGRAMA <ns desde la época>` y sale.
- `SPIKE_PAUSADO=1`: arranca en pausa (reposo, sin eventos).
- `SPIKE_DETALLE=1`: arranca con el nivel 2 desplegado.
- `SPIKE_SALIR_TRAS_MS=n`: sale a los n ms e imprime una línea `FLUIDEZ …`.

Con los dos spikes compilados: `python3 ../medir.py --salida resultados.json`.

`ui/CopyzaSpikeSans.ttf` es Adwaita Sans (SIL OFL 1.1) con las cifras tabulares fijadas por defecto; se genera con `../fuente/congelar_tnum.py` porque Slint no permite activar `tnum`.
