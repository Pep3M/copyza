# Fase 7: distribución y lanzamiento

Que Copyza se pueda instalar, actualizar y reportar en los tres sistemas sin compilarlo. Todo queda preparado y probado en la CI de ramas; **publicar** (etiquetar, crear el release, activar Pages y subir a winget, Scoop, AUR, Flathub y Homebrew) lo hace una persona.

- Paquetes: `empaquetado/` (un directorio por sistema, el icono y `rellenar.py`).
- Flujos: `.github/workflows/release.yml` y `.github/workflows/pages.yml`.
- Código: `crates/copyza-version` (versión, actualizaciones e informe de fallos), `copyza fallo` y `copyza distribucion` (oculta) en la CLI, la sección «Acerca de» de los ajustes (`copyza-app/src/acerca.rs`, `ui/acerca.slint`) y el delegado de macOS (`copyza-app/src/macos.rs`).
- Web: `web/` (español e inglés).

## 1. Principios

1. **Un solo origen para cada dato.** Las páginas man, la referencia de la CLI de la web y el `Info.plist` salen del propio binario (`copyza distribucion …`), y las sumas, el JSON de actualizaciones y los manifiestos de las tiendas, de los artefactos ya compilados (`rellenar.py`). Nada se copia a mano, así que nada se desfasa.
2. **Sin secretos, todo funciona igual, solo que sin firmar.** Cada paso de firma comprueba si su secreto existe; si no, se salta y lo dice con un aviso en el run. Así la rama de prueba ejercita el flujo entero.
3. **Lo que instala un paquete se quita al desinstalarlo**, como pedía la Fase 4: el MSI llama a `copyza integrar quitar`, el cask de Homebrew también, y Scoop en su `pre_uninstall`.
4. **Nada de telemetría.** Ni contadores de descargas propios, ni identificadores, ni «hola» al arrancar.

## 2. Windows

### 2.1 MSI con WiX 5, por usuario

`empaquetado/windows/copyza.wxs`, compilado por `paquetes.ps1` con `wix build`.

- **Por usuario** (`Scope="perUser"`), en `%LOCALAPPDATA%\Programs\Copyza`, con acceso en el menú Inicio y la carpeta en el `PATH` del usuario. *Por qué:* la integración de la Fase 4 es de `HKCU` y nunca pide administrador; un MSI por máquina obligaría a elevar para algo que después se escribe en el perfil de cada uno.
- **Integración**: una acción diferida `WixQuietExec` (sin consola) ejecuta `copyza integrar instalar --app …` al instalar, reparar o actualizar, y `copyza integrar quitar` antes de borrar los ficheros, solo al desinstalar de verdad (no cuando una versión nueva sustituye a la vieja). `Return="ignore"`: si fallara, Copyza queda instalado y `copyza integrar instalar` lo repite.
- **Desinstalación limpia**, comprobada en la CI: tras `msiexec /x` no quedan la carpeta, el verbo del Explorador, `HKCU\Software\Copyza\Instalacion` ni la entrada del `PATH`.
- **Por qué WiX 5 y no cargo-wix ni WiX 6.** cargo-wix genera un `.wxs` de WiX 3 por máquina, y WiX 3 ya no viene en las imágenes nuevas de GitHub. WiX 6 añade la «cuota de mantenimiento» (OSMF) a quien lo usa con fines comerciales; WiX 5 es MS-RL sin condiciones y se instala con `dotnet tool`.
- **Sin interfaz propia** (solo la barra de progreso de Windows Installer): para un instalador por usuario sin opciones, los diálogos de WixUI no aportan nada.
- **Versión de MSI**: Windows Installer solo entiende `X.Y.Z` (con `Z ≤ 65535`) y no tiene previas. `Version::para_msi` hace `Z = parche × 1000 + n` en la beta `n` y `parche × 1000 + 999` en la final: `0.9.0-beta.1` → `0.9.1`, `0.9.0` → `0.9.999`, `1.0.0` → `1.0.999`. Cada beta supera a la anterior y la final a todas sus betas (probado en `version.rs`).
- **UpgradeCode fijo** (`8e4b65e6-…`): no se cambia nunca, o las versiones nuevas no sustituirían a las viejas.

El zip portable lleva los dos `.exe`, la licencia y el fichero `copyza-instalacion` (§5.3) con `portable`.

### 2.2 Firma de código

Paso condicional con **Azure Trusted Signing** (`azure/trusted-signing-action`) si existe `AZURE_CLIENT_ID`; firma los `.exe` antes de empaquetar y el `.msi` después. *Por qué Azure y no SignPath:* SignPath Foundation es gratis para código abierto, pero exige solicitarlo y que su servidor firme a partir de los artefactos de un run (otra acción y otra configuración por su lado); Trusted Signing cuesta unos 10 USD al mes y es un paso de la CI. Cualquiera de los dos encaja en el mismo sitio del flujo. Sin firma, SmartScreen avisa la primera vez («Más información → Ejecutar de todas formas»); está dicho en la web.

**Pedir la firma gratis a SignPath Foundation (pasos para el mantenedor).** Mientras no haya firma, el aviso de SmartScreen («Windows protegió su PC», «editor desconocido») no se puede quitar: lo decide la reputación del certificado, no el fichero. Lo que sí se hizo en la beta 2 es que cada `.exe` lleve icono y VERSIONINFO (producto, versión, descripción, «Proyecto Copyza», licencia GPL; `empaquetado/windows/recursos.rs`), así que «Propiedades → Detalles» y el Administrador de tareas dicen qué es. Para firmar sin pagar:

1. Comprobar que se cumplen sus condiciones (https://signpath.org, «Terms»): licencia OSI (GPL-3.0-or-later lo es), repositorio público, proyecto mantenido y con una versión publicada, sin binarios ajenos sin firmar dentro, y todo lo firmado compilado en la CI pública (GitHub Actions) a partir del código del repositorio.
2. Activar la verificación en dos pasos en la cuenta de GitHub de cada persona con permiso de escritura (la piden).
3. Publicar en la web del proyecto (o en el README) una **política de firma de código**: quién es autor, quién revisa y quién aprueba cada firma (al principio, la misma persona en los tres papeles), y una línea de privacidad («Copyza no envía datos a ningún sitio salvo la comprobación de actualizaciones, desactivada por defecto»). Además, la frase que piden en la página de descargas: «Free code signing provided by SignPath.io, certificate by SignPath Foundation».
4. Rellenar la solicitud en https://signpath.org/apply con la URL del repositorio, la de la política y el correo del mantenedor. Tardan unos días en contestar.
5. Al aceptarla, dan una organización en app.signpath.io con un proyecto (`copyza`), una política de firma (`release-signing`) y una configuración de artefactos. Allí se conecta el repositorio de GitHub como «trusted build system» y se crea un token de API, que se guarda como secreto `SIGNPATH_API_TOKEN` del repositorio (más `SIGNPATH_ORGANIZACION` con el id).
6. En `release.yml`, en el sitio de los dos pasos de Azure (los `.exe` antes de `paquetes.ps1` y el `.msi` después): subir lo que hay que firmar con `actions/upload-artifact`, pedir la firma con `signpath/github-action-submit-signing-request` (`organization-id`, `project-slug: copyza`, `signing-policy-slug: release-signing`, `github-artifact-id`, `wait-for-completion: true`, `output-artifact-directory`) y seguir con lo firmado. Cada firma de una release la aprueba a mano el «approver» desde app.signpath.io (llega un correo).
7. El editor que enseña Windows pasa a ser «SignPath Foundation». SmartScreen sigue avisando las primeras semanas: la reputación del certificado sube con las descargas firmadas.

### 2.3 winget y Scoop

Plantillas en `empaquetado/windows/{winget,scoop}`; `rellenar.py` pone versión, fecha y sumas.
- **winget** (`Pep3M.Copyza`): el MSI, `Scope: user`, x64 y arm64. Se sube a `microsoft/winget-pkgs` con `wingetcreate` o un PR a mano.
- **Scoop**: el zip; `post_install` escribe `gestionada Scoop` en `copyza-instalacion` (las actualizaciones las trae Scoop) y pone los menús; `pre_uninstall` los quita. Con `checkver` y `autoupdate` para un bucket propio o `extras`.

### 2.5 La ventana, el icono y el instalador en Windows (beta 2)

Al instalar la beta 1 en un Windows 11 (pantalla con escala, captura del 2026-12-25) salieron tres fallos. Lo que se hizo y por qué:

- **La ventana se abría pequeña y «Nueva copia» quedaba cortada por abajo, sin barra para ver el resto.** Slint crea la ventana con el tamaño preferido de `app.slint`, que sin copias era 640×420 lógicos (pensado para la zona vacía), y el panel de la nueva copia, los ajustes y el registro no estaban dentro de un `ScrollView`. Ahora:
  - Se abre a 900×640 (980×720 con copias) y, en cuanto existe la ventana de winit, `src/pantalla.rs` la encoge y la centra si no cabe en su monitor (el 96 % del ancho y el 90 % del alto, para la barra de tareas: winit no da el área de trabajo), sin bajar del mínimo. No se recuerda el último tamaño: no había nada así y no compensaba un fichero de estado más para la beta.
  - Mínimo de 400×300 lógicos (800×600 a 150 % cabe entero). Todo lo que puede crecer va en un `ScrollView` (la nueva copia con sus favoritos, la zona vacía con las copias pendientes, la columna de secciones de los ajustes) y las columnas fijas ceden sitio con la ventana estrecha (la de copias de 264 a 184 px, la del registro de 330 a 220, la de ajustes de 168 a 136); el nombre «Copyza» y la velocidad total de la barra se ocultan por debajo de 560 y 640 px.
  - `tests/caber.rs` monta cada pantalla (vacía, con pendientes, nueva copia y movimiento, vista previa en sus tres estados, registro, las nueve secciones de ajustes, una y tres copias en los tres modos de apertura, conflictos y el aviso de la ventana) con textos largos en una ventana de 400×300 y comprueba que lo mínimo que pide el contenido (`contenido-min-ancho` y `-alto` de `VentanaPrincipal`) no pasa de ahí. Encontró, además de lo de arriba, la casilla «Recordar siempre» y el título del panel de conflictos, que ensanchaban la ventana con textos largos.
  - Tipografía: se mantiene (14 px el texto, 12 el pequeño, 32 px los controles). Es lo mismo que usa Windows 11 (Fluent: cuerpo de 14 px y controles de 32), y en la captura el problema no era el tamaño sino que no hubiera desplazamiento. Reducirla habría ido contra los bocetos aprobados y contra el contraste comprobado en `tests/tema.rs`.
  - Comprobado de verdad con capturas en Xvfb (pantallas de 800×600 y 1024×700 a escala 1, 1,25, 1,5 y 2, cada pantalla y sección) y en el Windows 11 del usuario. A 800×600 y 200 % (400×300 lógicos, una combinación que Windows no ofrece) la ventana se queda en su mínimo y sobresale un poco; la columna de copias con dos copias deja el detalle muy estrecho por debajo de ~520 px de ancho lógico (botones de la cabecera cortados), aceptable para un caso tan raro.
  - En la captura del usuario tampoco salían los botones de cerrar: «✕» y «✓» no están en Copyza Sans y en Windows el sustituto del sistema no los pintaba. Ahora se dibujan con un `Path` (`Aspa` y `Marca`, en `componentes/boton.slint`).
- **Sin icono.** El icono ya existía (`empaquetado/icono`, SVG, PNG, `.ico` de 16 a 256 y `.icns`) y lo usaban el MSI (Agregar o quitar programas y el acceso directo), el .desktop, el AppImage, el Flatpak y Copyza.app, pero no los `.exe` ni la ventana. Ahora: `build.rs` de copyza-app y copyza-cli incrusta el `.ico` y el VERSIONINFO con `embed-resource` (MIT; solo se compila en Windows) y la ventana lleva `icon:` en `app.slint` (`copyza-256.png`: winit lo pone en la barra de título, en la barra de tareas y en Alt+Tab, y en X11). En Linux la ventana se identifica con `io.github.pep3m.copyza` (`slint::set_xdg_app_id`), el nombre del .desktop, para que Wayland y X11 le pongan su icono (`StartupWMClass` cambia a lo mismo).
- **El MSI «hacía como que revisaba» y no enseñaba el paso de instalar.** No llevaba ninguna interfaz de WiX: Windows Installer solo enseña su ventanita de «Preparando…» y luego instala sin decir nada. Ahora usa **WixUI_Minimal** de `WixToolset.UI.wixext` 5.0.2 con `-culture es-ES` (bienvenida con la licencia GPL y «Instalar», progreso y final con la casilla «Abrir Copyza», marcada). *Por qué Minimal y no InstallDir:* el MSI es por usuario y va siempre a `%LOCALAPPDATA%\Programs\Copyza`; elegir carpeta solo añadiría un paso y la posibilidad de una ruta donde el usuario no puede escribir. La prueba de `release.yml` sigue instalando y desinstalando en silencio y además comprueba en la tabla `Dialog` que están `WelcomeEulaDlg`, `ProgressDlg` y `ExitDialog`, que el final lanza `AbrirCopyza`, que el idioma del paquete es el 3082 (español) y que los dos `.exe` llevan icono y VERSIONINFO.

### 2.4 Lo que no se hizo: MSIX y el primer nivel del menú de Windows 11

El menú nuevo de Windows 11 solo enseña en su primer nivel las extensiones con **identidad de paquete** que implementan `IExplorerCommand`: un servidor COM (DLL dentro del Explorador o `.exe` fuera de proceso) registrado desde un MSIX **firmado** (o un paquete «disperso» junto al MSI, también firmado). Sin certificado de firma no se puede ni instalar para probarlo, y la DLL rompe el principio 2 de la Fase 4 («nada dentro del Explorador»). Queda para cuando haya firma: un servidor COM fuera de proceso en `copyza-app` (sin DLL) y un paquete disperso. Mientras, los verbos salen en «Mostrar más opciones».

## 3. macOS

### 3.1 Copyza.app universal y DMG

`empaquetado/macos/paquetes.sh`, en un runner Intel que compila `x86_64-apple-darwin` y `aarch64-apple-darwin` y las junta con `lipo`. *Por qué en Intel:* los runners ARM escasean y GitHub cancela el job tras esperar (ver `ci.yml`); compilar para ARM desde Intel no lo necesita.

- `Contents/Info.plist` es el de la Fase 4 (`copyza distribucion info-plist`), ahora con `CFBundleIconFile`, y la versión corta numérica (`0.9.0`).
- `Contents/MacOS/` lleva `copyza-app` y `copyza` (la CLI, que el cask enlaza al `PATH`).
- **Firma**: con `APPLE_CERTIFICADO` (p12 en base64) se importa en un llavero temporal y se firma con runtime endurecido; con `APPLE_ID`, `APPLE_EQUIPO` y `APPLE_CLAVE_APP`, además se notariza con `notarytool` y se grapa. Sin ellos, firma ad hoc (en Apple Silicon nada se ejecuta sin firma) y Gatekeeper pide «clic derecho → Abrir» la primera vez. Notarizar exige la cuenta de desarrollador de 99 USD al año (riesgo ya anotado en el PLAN).
- El DMG (UDZO) lleva la aplicación y un enlace a `/Applications`.

### 3.2 Soltar sobre el icono: `application:openURLs:`

Pendiente de la Fase 4 (§5). macOS entrega lo soltado como un evento de Apple que AppKit pasa al delegado de la aplicación, y el delegado es el de winit 0.30, que no implementa ese método. **Sin reescribir la aplicación**: tras crear la ventana (winit ya puso su delegado en `EventLoop::new`) y antes de correr el bucle (antes de `finishLaunching`, para que también llegue lo soltado al abrirla), `macos::recibir_lo_soltado` **añade** el método a la clase del delegado con `class_addMethod`. Si un día winit lo implementa, `class_addMethod` no pisa el suyo: devuelve `NO` y se avisa por stderr. Las rutas van por `bandeja::recibir` como un pedido «Nueva copia», el mismo camino que la instancia única.

Se prueba en la CI con `open -a Copyza.app fichero` (manda el mismo evento `odoc` que soltar en el Dock) y `COPYZA_PRUEBA_SOLTAR=1`, que hace que la aplicación escriba `SOLTADO <ruta>`.

### 3.3 Homebrew

Plantilla de cask (`empaquetado/macos/homebrew/copyza.rb.plantilla`): `app`, `binary` para la CLI, `uninstall script` con `copyza integrar quitar` y `zap` de las carpetas de Copyza. `homebrew/cask` ya no acepta aplicaciones sin notarizar: hasta tener la firma, va en un tap propio (`Pep3M/homebrew-copyza`).

### 3.4 Lo que no se hizo: NSServices y Finder Sync

Los dos necesitan el paquete firmado: `NSServices` en el `Info.plist` obliga a atender el servicio desde Objective-C (un `servicesProvider`) y una Finder Sync Extension es un `.appex` firmado con Xcode. Los Servicios de Automator de la Fase 4 ya dan «Copiar con Copyza» sin firma; se revisa cuando haya certificado.

## 4. Linux

Todo sale de una misma carpeta (`empaquetado/linux/preparar.sh`), que es el `.tar.gz`: binarios, `.desktop`, AppStream, iconos, páginas man y `copyza-instalacion`. Se compila en **Ubuntu 22.04** (glibc 2.35) para que arranque en distribuciones de hace unos años. Id de la aplicación en todos: `io.github.pep3m.copyza` (el de Flathub y el `CFBundleIdentifier`).

### 4.1 `.tar.gz` y AppImage

- El `.tar.gz` es «suelto»: se actualiza solo si se activa (§5.3).
- AppImage con `appimagetool`; `AppRun` abre la ventana con los argumentos, y `Copyza.AppImage cli …` es la CLI (así sirve `Copyza.AppImage cli integrar instalar --app "$APPIMAGE"`). **No se empaquetan bibliotecas**: fontconfig y xkbcommon están en cualquier escritorio, y meter las de una distribución en otra da más problemas que los que quita. Sin la información de actualización de AppImage: Copyza usa su JSON firmado.

### 4.2 `.deb` y `.rpm` con nfpm

*Por qué nfpm y no cargo-deb y cargo-generate-rpm:* un solo fichero de configuración para los dos formatos, a partir de binarios ya compilados de dos crates, y la versión SemVer se traduce sola (`0.9.0-beta.1` → `0.9.0~beta.1`, que dpkg y rpm ordenan antes que `0.9.0`).

- Instalan el `.desktop` del sistema (`io.github.pep3m.copyza.desktop`, con `Icon=` propio), así que `copyza integrar instalar` **ya no pone el del usuario** si encuentra ese fichero en `$XDG_DATA_DIRS` (si no, saldría dos veces en el menú).
- Los menús de los gestores de ficheros **no** se instalan para todo el sistema: los de la Fase 4 son del usuario y en su idioma, y un paquete del sistema no puede escribir en las carpetas personales. Cada usuario lanza `copyza integrar instalar` (la web lo dice).
- `copyza-instalacion` con `gestionada …`: las actualizaciones las trae apt o dnf.

### 4.3 Flatpak: `--filesystem=host`, y por qué

Manifiesto para Flathub en `empaquetado/linux/flatpak/`, que compila desde el código con la extensión `rust-stable` y sin red (`cargo-sources.json`, generado por el flujo de release con `flatpak-cargo-generator`).

**Permisos: `--filesystem=host`, no portales.** Un copiador tiene que leer y escribir en las rutas que el usuario elija, con el sistema de ficheros de verdad:
- los portales dan rutas de FUSE (`/run/user/…/doc/…`) por fichero o carpeta elegidos en un diálogo; por FUSE no hay `FICLONE` (clonar), ni `copy_file_range` entre volúmenes, ni xattrs, permisos y fechas completos, y cada operación pasa por un proceso más: justo lo que mide y cuida Copyza;
- soltar ficheros desde el gestor de ficheros, los menús contextuales, los discos en `/media` y `/run/media`, y reanudar una copia desde su diario (que guarda rutas reales) dejarían de funcionar.

Es la misma decisión que toman en Flathub los gestores de ficheros y las herramientas de copia de seguridad. El resto es lo mínimo: Wayland con X11 de reserva, `dri`, red (copias por SSH), notificaciones, la bandeja y, en el bus del sistema, UDisks2 (expulsar) y logind (no suspender). Dentro del Flatpak no tiene sentido `copyza integrar` (las rutas son del sandbox) y las actualizaciones las trae Flatpak.

Para Flathub faltan, antes de enviarlo: capturas de pantalla en el AppStream (las pide su revisión) y fijar `commit` al de la etiqueta (lo hace `rellenar.py`).

### 4.4 AUR

`copyza-bin` con los `.tar.gz` del release. pacman no admite `-` en `pkgver` y ordena `0.9.0_beta.1` **después** de `0.9.0`; `rellenar.py` usa `0.9.0beta1`, que va antes. El `.SRCINFO` también lo escribe `rellenar.py`; se comprobó que es idéntico al de `makepkg --printsrcinfo`.

## 5. Actualizaciones automáticas

### 5.1 Desactivadas por defecto

Opción en **Ajustes → Acerca de → «Buscar actualizaciones al abrir»**, apagada al instalar. *Por qué apagada y no «encendida con aviso»:* cualquier petición a un servidor revela la IP y la hora en que se usa el programa, y un copiador no necesita red para hacer su trabajo. Quien la activa sabe lo que hace; el resto ve «Buscar ahora» y los avisos de versión nueva en la web. Encendida, se comprueba **una vez al día como mucho** (`actualizaciones.json` guarda la fecha) y la petición es la misma para todos: la descarga de un fichero público de GitHub, sin cabeceras ni identificadores propios.

Las preferencias van en `actualizaciones.json`, junto a `ajustes.json` y aparte de él: la fecha de la última comprobación no es un ajuste, y así esta fase no toca el formato de los ajustes.

### 5.2 Firma: minisign

`copyza-actualizacion.json` (versión, fecha, notas y, por artefacto, URL, SHA-256 y tamaño) va firmado con **minisign** (Ed25519 sobre el BLAKE2b del fichero) y Copyza lo verifica con `minisign-verify` (MIT, sin dependencias) y la clave pública incrustada al compilar (`crates/copyza-version/clave-publica.txt`, o la variable `COPYZA_CLAVE_PUBLICA`). *Por qué minisign y no ed25519-dalek a pelo:* es un formato estándar con herramienta para firmar en la CI (`apt install minisign`) y para que cualquiera verifique a mano; la firma cubre el JSON entero, así que las sumas de los artefactos quedan firmadas con él. Se rechazan las firmas «legacy» sin prehash y las URL que no son `https`.

- **Sin clave en la compilación**, la opción se ve pero no busca, y lo dice.
- **Nunca hacia atrás**: solo se ofrece una versión mayor que la actual (un JSON viejo repetido no hace nada).
- `/releases/latest` no incluye los releases marcados como «pre-release», así que **las betas se publican sin esa marca** (§8).

**Generar el par de claves** (una vez, en un equipo de confianza; no lo genera la CI):

```sh
minisign -G -W -p copyza.pub -s copyza.key   # -W: sin contraseña, para la CI
```

1. La segunda línea de `copyza.pub` (empieza por `RW`) se pega en `crates/copyza-version/clave-publica.txt` y se hace commit.
2. El contenido entero de `copyza.key` va al secreto `COPYZA_CLAVE_ACTUALIZACIONES` del repositorio (`gh secret set COPYZA_CLAVE_ACTUALIZACIONES < copyza.key`).
3. `copyza.key` se guarda fuera de línea (un gestor de contraseñas). Si se pierde, las instalaciones existentes no aceptarán la clave nueva: habría que actualizar a mano una vez.

*Por qué sin contraseña:* con contraseña, la CI necesitaría también la contraseña como secreto, que protege lo mismo; el secreto de GitHub ya está cifrado y solo lo ven los flujos de este repositorio.

### 5.3 Cómo se aplica, según cómo se instaló

Cada formato deja junto a los ejecutables un fichero `copyza-instalacion` (en macOS, en `Contents/Resources`; en los paquetes, en `/usr/share/copyza`):

| Instalación | Marca | Al actualizar |
|---|---|---|
| MSI (y winget) | `msi` | Baja el MSI nuevo, lo verifica y lo abre |
| Zip portable | `portable` | Sustituye los `.exe` (el viejo pasa a `.old`, que se borra al arrancar: un `.exe` en uso se puede renombrar pero no sobrescribir) |
| DMG (y Homebrew) | `macos-app` | Baja el DMG nuevo y lo abre |
| AppImage | (`$APPIMAGE`) | Sustituye el `.AppImage` (copia junto a él, `fsync` y renombrado) |
| `.tar.gz` | `suelta` | Sustituye `copyza` y `copyza-app` |
| deb, rpm, AUR, Flatpak, Scoop | `gestionada …` | Solo avisa: «actualiza con …» |
| Compilada a mano | (ninguna) | Solo avisa |

Lo descargado se comprueba (tamaño y SHA-256 del JSON firmado) antes de tocar nada, y los archivos se descomprimen en una carpeta temporal junto a los ejecutables: si falta alguno de los dos binarios, no se sustituye ninguno.

### 5.4 Descargas con `curl` del sistema

Viene con Windows 10 1803+, macOS y cualquier Linux. *Por qué no `ureq` o `reqwest`:* meterían una pila TLS (rustls con ring, o OpenSSL) para dos descargas al día como mucho, y con ella sus avisos de seguridad y su tamaño. La seguridad la da la firma, no el transporte, y `curl` respeta los certificados y el proxy del sistema. Se llama con `--proto =https` (también en las redirecciones), límites de tamaño y tiempo, y sin consola en Windows.

## 6. Beta pública: informes de fallos y web

- **Plantillas** (`.github/ISSUE_TEMPLATE`): fallo, **pérdida de datos** (con etiqueta de prioridad y la advertencia de no tocar origen ni destino), rendimiento e idea; las incidencias en blanco, desactivadas, y la seguridad, al aviso privado (`SECURITY.md`).
- **«Informar de un fallo»**: en Ajustes → Acerca de se ven los datos que irán (versión, sistema y su versión, arquitectura, escritorio en Linux, forma de instalación) y cuatro botones que abren el formulario de GitHub con el campo «Entorno» relleno. En la CLI, `copyza fallo [--tipo …] [--abrir]` los escribe y solo abre el navegador con `--abrir`. Nunca el nombre del equipo, del usuario, rutas ni direcciones (hay un test que lo comprueba), y nada se envía solo: el usuario revisa el formulario y lo manda.
- **Web** (`web/`): HTML y una hoja CSS, sin JavaScript ni framework; español y una versión en inglés. Las comparativas son las de `docs/benchmarks.md`, con fecha y máquina, también donde Copyza **no** gana. La referencia de la CLI (`web/cli/` al construir) la genera `copyza distribucion html` en el flujo de Pages, así que siempre es la de `main`. El flujo construye siempre y solo despliega desde `main` si la variable `COPYZA_PAGES` vale `si`.

## 7. Flujo de release

`release.yml`, al empujar una etiqueta `v*` o, en modo prueba, a mano (`workflow_dispatch`, que GitHub solo ofrece cuando el flujo ya está en `main`) o empujando a una rama `prueba-release/<algo>` (`git push origin HEAD:prueba-release/x`; así se probó desde `fase7`, y ningún otro flujo corre en esas ramas):

1. **preparar**: versión de la etiqueta, que tiene que coincidir con `Cargo.toml`; desde una rama, siempre modo prueba.
2. **linux** (x86_64 y aarch64, Ubuntu 22.04), **windows** (x86_64 y aarch64), **macos** (universal), **flatpak** (x86_64): compilan con el perfil `distribucion`, firman si hay secretos, empaquetan y **prueban el paquete**: instalar el `.deb` y quitarlo, el `.rpm` por dentro, el AppImage arrancando, el MSI instalando, integrando y desinstalando limpio, el DMG con sus dos arquitecturas y soltar sobre el icono, y el Flatpak instalado y arrancando su CLI.
3. **publicar**: `rellenar.py` (sumas, JSON y manifiestos), firma del JSON con minisign y verificación con el `copyza` recién compilado; sin el secreto, la misma prueba con una clave de usar y tirar, más un JSON retocado que tiene que fallar. Con etiqueta y fuera del modo prueba, `gh release create --draft`.

En modo prueba los pasos de prueba no rompen el run (cada job rojo es un correo); su resultado sale en líneas `RESULTADO release …` del resumen. Todo lo generado queda en el artefacto `release-<versión>-prueba`.

## 8. Versiones

- **Beta**: `0.9.0-beta.N`. `0.9` dice «casi completa, aún sin garantías»; el sufijo `-beta.N`, que cada beta es reemplazable por la siguiente.
- **Final**: `1.0.0` al cerrar la beta (casilla «Versión 1.0» del PLAN), cuando no queden informes de pérdida de datos abiertos y se hayan pasado las pruebas a mano del protocolo en los tres sistemas.
- La versión vive en `[workspace.package]` de `Cargo.toml`; `CHANGELOG.md` sigue Keep a Changelog y su sección de cada versión son las notas del release.
- Las betas se publican **sin** la marca de pre-release de GitHub (§5.2).

Para publicar: sección en `CHANGELOG.md`, versión en `Cargo.toml`, commit, `git tag v0.9.0-beta.1 && git push --tags`, revisar el borrador y publicarlo. Después, los manifiestos de `copyza-<versión>-manifiestos.zip` a cada tienda.

## 9. Pruebas

- `copyza-version`: orden de SemVer, versión de MSI, datos del sistema sin nada personal, URL del informe, y de punta a punta sin red (`tests/actualizar.rs`): un JSON firmado en el formato de minisign se acepta; con otra clave, retocado, con la firma de otro fichero o con URL sin https, no; versiones iguales o anteriores no son novedad; una descarga que no casa se borra; un archivo portable sustituye los dos binarios y, si falta uno, no toca nada.
- `release.yml`: las pruebas de los paquetes del §7.
- A mano (no hay forma en la CI): soltar sobre el icono del Dock de verdad, la actualización de un MSI instalado a otro, Gatekeeper con el DMG firmado y SmartScreen con el MSI firmado.

## 10. Lo que queda para publicar

| Qué | Quién y cómo |
|---|---|
| Par de claves de actualización | §5.2 |
| Firma de Windows | Cuenta de Azure Trusted Signing (o SignPath Foundation) y sus secretos (§2.2) |
| Firma y notarización de macOS | Cuenta de desarrollador de Apple y sus secretos (§3.1) |
| Etiqueta y release | §8 |
| Pages | Activar Pages con «GitHub Actions» y la variable `COPYZA_PAGES=si` |
| winget, Scoop, AUR, Flathub, Homebrew | Los manifiestos del release; Flathub necesita capturas en el AppStream |
| MSIX y primer nivel del menú de Windows 11 | Tras la firma (§2.4) |
