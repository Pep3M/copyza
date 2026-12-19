# Producto: funciones, diseño e información

## Principios de diseño

El diseño tiene que **transmitir eficiencia**: si la herramienta parece lenta o recargada, el usuario no se cree que sea rápida.

1. **Arranca al instante**: menos de 200 ms hasta la ventana y nada de pantallas de carga. La ventana de copia aparece antes de terminar de listar los ficheros.
2. **Sobria**: una sola tipografía, números tabulares (que no bailen al cambiar), un color de acento y mucho espacio. Claro y oscuro según el sistema.
3. **Movimiento que informa**: las animaciones solo existen si dicen algo (velocidad, fase, cuello de botella). Nada decorativo.
4. **Honesta**: el tiempo restante se estabiliza y no salta de 2 minutos a 3 horas. Si no lo sabe, lo dice ("calculando…").
5. **Nunca bloquea**: los conflictos y errores se acumulan en un panel y la copia sigue con lo demás. No hay diálogos modales a mitad de la copia, salvo que el usuario lo pida.
6. **Información a la carta**: cada nivel de detalle se despliega sin cambiar de ventana.
7. **Respeto**: sin publicidad. Sin telemetría por defecto; si se ofrece, opcional y anónima.
8. **Nativa en cada sistema**: atajos, menús, notificaciones e integración con el explorador como espera cada plataforma.

## Niveles de información

El usuario elige el nivel por defecto y puede desplegar más en cualquier copia.

| Nivel | Para quién | Qué muestra |
|---|---|---|
| **0 · Mínimo** | "Solo quiero que copie" | Barra, tiempo restante, pausa y cancelar |
| **1 · Normal** (por defecto) | La mayoría | + velocidad, ficheros x de y, fichero actual, estado de la verificación, avisos |
| **2 · Detallado** | Curiosos | + gráfico de velocidad, **qué limita la copia** ("disco destino", "red", "CPU", "antivirus"), estrategia elegida y por qué ("clonado instantáneo", "8 hilos: muchos ficheros pequeños", "zstd-3, ratio 2,4×"), **ahorro** (bytes no enviados por deduplicación o compresión), cola por disco |
| **3 · Motor** | Expertos | + rendimiento por etapa, ocupación de buffers, IOPS, profundidad de cola, RTT, registro de decisiones del optimizador, exportar a JSON |

Al terminar se ve un **informe**: resumen, tiempo, velocidad media, ahorro, errores con su motivo y solución sugerida, y la opción de exportar el manifiesto de hashes.

## Funciones

### Esenciales (MVP)

- Copiar y mover (mover en el mismo volumen = renombrar, instantáneo).
- **Cola automática por disco físico**: las copias al mismo disco se encadenan y las de discos distintos van en paralelo.
- Pausa, reanudación y cancelación. **Reanuda incluso tras reiniciar o perder la corriente** (diario).
- **Verificación con hash** leyendo realmente el disco, activa por defecto en el modo "seguro".
- Errores que no detienen la copia: reintento, saltar, informe final.
- **Conflictos con criterio**: si son idénticos (mismo hash), se saltan sin preguntar. Si no: reemplazar si es más nuevo, conservar ambos, comparar, recordar la decisión para el resto.
- **Comprobaciones previas**: espacio libre suficiente; ficheros de más de 4 GB hacia FAT32; nombres o rutas no válidos en el destino (exFAT, NTFS, rutas largas); permisos.
- Conservar fechas, permisos, atributos y, según la plataforma, ACL, xattrs y ADS; enlaces simbólicos; ficheros dispersos (*sparse*).

### Comodidad

- Sustituir la copia del explorador (Windows) o un menú contextual "Copiar con Copyza" (macOS y Linux).
- Arrastrar y soltar a la ventana o al icono de la bandeja.
- **Vista previa** antes de copiar: "se copiarán 3 200 ficheros (14 GB), se saltarán 800 idénticos, hay espacio".
- Al terminar: notificación, expulsar el USB de forma segura, suspender o apagar.
- Impedir que el equipo se suspenda durante la copia.
- **Modo discreto**: prioridad baja para no molestar mientras se juega o trabaja.
- Historial con búsqueda ("¿cuándo copié esta carpeta y estaba bien?").
- Destinos favoritos y **perfiles** ("Backup de fotos → disco USB, verificar, saltar idénticos").
- Espejo / sincronización con **vista previa obligatoria de lo que se borra**.
- Copias programadas.
- Atajos de teclado completos.
- CLI completa (`copyza cp`, `copyza mv`, `copyza sync`, `copyza verify`) con salida JSON para scripts.
- Idiomas: español e inglés de entrada.

### Entre equipos de casa

- **Emparejamiento LAN**: los equipos con Copyza se descubren solos (mDNS) y se emparejan con un código. Copiar a "Portátil de Ana" es igual que copiar a una carpeta.
- Compresión, empaquetado y deduplicación automáticos cuando compensa (ver [04-optimizador-adaptativo](investigacion/04-optimizador-adaptativo.md)).
- Reanudación por trozos si se corta la wifi.
- Destinos SSH para quien tenga servidores.

### Integridad avanzada

- Generar y verificar manifiestos (`.blake3`, `.sha256`) compatibles con las herramientas estándar.
- "Verificar esta carpeta contra su manifiesto" (detección de bit rot en backups).
- Registros de recuperación opcionales (estilo PAR2) para archivos a largo plazo.
- **Modo disco dañado**: reintentos con bloques cada vez más pequeños para rescatar lo legible (estilo ddrescue ligero) y un informe de lo irrecuperable.

### Futuro

- NVMe copy offload cuando esté en el kernel.
- Server-side copy en NAS (SMB/NFS) cuando el explorador no lo use.
- Destinos en la nube (S3/R2, etc.).
- Registros de recuperación integrados en el formato de los paquetes.
