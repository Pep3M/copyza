# Cambios

Formato de [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/); versiones con [SemVer](https://semver.org/lang/es/). Esquema de Copyza (ver [docs/diseno/fase7.md](docs/diseno/fase7.md) §8): `0.9.0-beta.N` durante la beta pública y `1.0.0` al cerrarla. La sección de cada versión es la que el flujo de release copia como notas.

## [Sin publicar]

## [0.9.0-beta.2]

Arreglos de lo visto al instalar la beta 1 en Windows 11.

### Ventana
- La ventana se abre más grande (900×640) y, si no cabe en la pantalla (por ejemplo, 1366×768 a 150 %), se encoge y se centra en ella.
- «Nueva copia», la zona vacía y la columna de los ajustes se desplazan cuando no caben, en vez de quedar cortadas por abajo sin manera de ver el resto. Se puede hacer más pequeña (400×300) y todo sigue al alcance; un test comprueba que ninguna pantalla pide más.
- La columna de copias, la del registro y la de los ajustes ceden sitio con la ventana estrecha; las rutas y los textos largos se cortan con «…» o se ajustan en vez de salirse.
- Los botones de cerrar (✕) y las marcas de las casillas se dibujan, en vez de usar un glifo que en Windows no salía.

### Windows
- Icono de Copyza en los .exe, la ventana, la barra de tareas y el menú Inicio, y datos del programa (nombre, versión, descripción, licencia) en «Propiedades → Detalles».
- El instalador MSI tiene ahora su interfaz, en español: bienvenida con la licencia, «Instalar», el progreso y, al final, «Abrir Copyza».

### Linux
- La ventana se identifica como `io.github.pep3m.copyza` (Wayland y X11), la del .desktop, para que el escritorio le ponga su icono.

## [0.9.0-beta.1]

Primera beta pública. Lo que trae:

### Copiar, mover y verificar
- Motor con integridad: cada fichero se escribe en un temporal, se verifica contra el hash leído del origen (BLAKE3; SHA-256 para manifiestos) y se renombra al final; un diario permite reanudar tras un corte de luz, un cuelgue o Ctrl+C (`copyza resume`).
- Estrategia por fichero: renombrar en el mismo volumen, clonar en sistemas CoW (Btrfs, XFS, APFS, ReFS), copia del núcleo o flujo propio con lectura única.
- Cola por disco físico, grupo de ficheros pequeños en paralelo, límite de velocidad y modo discreto.
- CLI `copyza` con `cp`, `mv`, `verify`, `resume`, `list`, `historial`, salida JSON y códigos de salida estables.

### Interfaz
- Ventana con pestañas Copias, Registro y Ajustes; cola ordenable, gráfica con el cuello de botella, conflictos no modales, vista previa antes de copiar, bandeja, notificaciones y «al terminar» (expulsar, suspender, apagar).
- Español e inglés, tema claro y oscuro, teclado y lector de pantalla.

### Integración con el sistema
- «Copiar con Copyza…» en Nautilus, Dolphin, Thunar, Nemo, Finder (Servicios) y el Explorador (menú y, opcional, Ctrl+V), todo del usuario y reversible (`copyza integrar`).

### Red e integridad avanzada
- Copias entre equipos por SSH con un agente (`copyza agent`): empaquetado de ficheros pequeños, zstd, deduplicación y reanudación por trozo.
- Equipos de la red de casa sin SSH: se descubren solos (mDNS), se emparejan con un código de 6 cifras (`copyza equipos emparejar`) y se copia a `copyza://equipo/ruta` por QUIC, con delta para lo que ya está; en la ventana, como fichas de destino y en Ajustes → Equipos.
- Manifiestos `.blake3` y `.sha256`, registros de recuperación Reed-Solomon (`copyza manifiesto`, `copyza reparar`), rescate de discos dañados y espejo con vista previa obligatoria de borrados (`copyza espejo`).

### Distribución (Fase 7)
- Paquetes: MSI y zip portable para Windows, DMG universal con `Copyza.app` para macOS, AppImage, `.deb`, `.rpm` y `.tar.gz` para Linux, y manifiestos de winget, Scoop, Homebrew, AUR y Flathub.
- Actualizaciones opcionales (desactivadas por defecto) con firma minisign verificada contra la clave incrustada.
- «Informar de un fallo» en Ajustes → Acerca de y `copyza fallo`, con los datos del sistema a la vista y sin nada personal.
- En macOS, soltar ficheros sobre el icono de Copyza abre «Nueva copia» con ellos.

[Sin publicar]: https://github.com/Pep3M/copyza/compare/v0.9.0-beta.2...HEAD
[0.9.0-beta.2]: https://github.com/Pep3M/copyza/compare/v0.9.0-beta.1...v0.9.0-beta.2
[0.9.0-beta.1]: https://github.com/Pep3M/copyza/releases/tag/v0.9.0-beta.1
