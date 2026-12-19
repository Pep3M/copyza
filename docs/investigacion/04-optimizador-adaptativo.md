# El optimizador adaptativo: exprimir el límite físico

Principio: **gastar un recurso que sobra para ahorrar del que escasea**, decidiendo en tiempo real.

## La copia como tubería

```
leer → [empaquetar] → [comprimir] → red → [descomprimir] → [desempaquetar] → escribir
```

Medido en bytes originales por segundo:

```
velocidad = mín( lectura, compresión, red × ratio, descompresión, escritura )
```

**Comprimir compensa** cuando la red es el cuello de botella, sobra CPU y los datos se comprimen.

Ejemplos:

- 1 Gbit/s (~115 MB/s), texto con ratio 4, zstd-3 a ~500 MB/s por núcleo: se pasa de 115 a ≈460 MB/s.
- El mismo enlace con vídeo (ratio ≈1): comprimir no aporta nada.
- 10 Gbit/s con una CPU débil: la compresión frena; conviene bajar el nivel o no comprimir.

## Ficheros pequeños: la latencia manda

```
tiempo ≈ nº_ficheros × coste_por_fichero + tamaño_total / velocidad
```

Con 200 000 ficheros y 20 ms de RTT, copiar uno a uno lleva horas; empaquetarlos en un flujo continuo lleva segundos o minutos. La ganancia es de **100 veces o más**. Requiere un agente en el destino (como rsync); contra un SMB "tonto" no se puede.

## Bucle de control (como el control de congestión de TCP)

1. **Medir** cada etapa: MB/s, ocupación de los buffers entre etapas y RTT. El cuello de botella es la etapa con la entrada llena y la salida vacía.
2. **Estimar la compresibilidad**: por extensión o tipo MIME (nada de `.jpg`, `.mp4` o `.zip`) y por muestra (comprimir 64 KB y medir el ratio).
3. **Ajustar** con histéresis, sin oscilar: nivel de zstd (`--adapt` ya existe), tamaño de los paquetes, número de flujos y de hilos de escritura.
4. **Explorar y explotar**: tipo *multi-armed bandit*, con un punto de partida basado en el perfil del hardware para copias cortas.

## Catálogo de técnicas

| Sobra | Escasea | Técnica |
|---|---|---|
| CPU | Red | Compresión adaptativa (zstd) |
| CPU | Red | Diccionario zstd entrenado para ficheros pequeños parecidos (puede doblar el ratio) |
| CPU (hash) | Red y disco | Deduplicación: si el destino ya tiene el hash, no se envía |
| CPU (hash) | Red | Delta por chunking según contenido |
| RAM | Latencia | Buffers entre etapas que absorben tirones |
| Conexiones | Latencia y pérdidas | Varios flujos, BBR, QUIC |
| Tiempo muerto | Tiempo total | Enviar mientras se lista; grandes primero, pequeños rellenando |
| Información | Saltos de disco | Leer en orden físico en HDD (FIEMAP) |
| Información | Fragmentación | Reservar el tamaño final de antemano (`fallocate`) |

## Techo teórico

```
velocidad máx. ≈ ancho_de_banda_cuello × ratio_compresión × (1 − fracción_ya_presente_en_destino)
```

Es decir, el límite físico multiplicado por la redundancia de los datos, que es lo máximo que permite Shannon.

## Límites

- En local (disco a disco en la misma máquina) comprimir no aporta: no hay cable lento.
- Medir tiene un coste: las copias cortas necesitan buenos valores por defecto.
- Hay que tener en cuenta la energía en batería.
- El antivirus en Windows no se puede evitar sin exclusiones.

## Ganancias esperadas (estimadas, a validar con benchmarks)

| Escenario | Frente al Explorador | Frente al mejor actual |
|---|---|---|
| Fichero grande SSD→SSD | ~0 % | ~0 % |
| Copia + verificación | 2× | 1,2–1,5× |
| 100 000 pequeños en NVMe | 5–20× | 1,5–3× |
| Muchos pequeños en HDD (orden físico) | 3–10× | 2–4× |
| Mismo volumen CoW | Instantáneo | Instantáneo |
| Pequeños por red con agente | 10–100×+ | 2–5× |
