# Fase 4: integración con el sistema

Copyza tiene que estar donde ya se copian ficheros: el menú contextual del explorador, Ctrl+V y el icono de la aplicación. Esta fase pone las acciones de Copyza en los exploradores de los tres sistemas sin romper nada del usuario y de forma que se quiten sin dejar rastro.

- Código: `crates/copyza-shell`.
- Orden de la CLI: `copyza integrar instalar|quitar|estado [--gestor …]`.
- En la aplicación, unos pocos argumentos nuevos de `copyza-app`.
- Pruebas a mano: [protocolo](../benchmarks/protocolo.md), caso 8.

## 1. Principios

1. **Todo es del usuario.** Ficheros en su carpeta personal y claves en `HKEY_CURRENT_USER`. Nunca hace falta administrador, y no hay nada en el sistema que se pueda quedar huérfano.
2. **Nada dentro del proceso del explorador.** No hay DLL de extensión del shell, ni ganchos inyectados, ni plugins compilados contra Nautilus. Si Copyza falla o se borra, el explorador sigue como siempre.

   *Por qué:* una extensión que se cuelga en el Explorador cuelga todas las ventanas del usuario, y es la queja más repetida de TeraCopy y compañía. Con verbos estáticos, scripts y ficheros `.desktop`, lo peor que puede pasar es que una entrada del menú no haga nada.
3. **Lo que se instala lleva la marca `X-Copyza-Integracion`.** Según el formato, es una clave propia, un comentario, un valor del registro o el `unique-id` de Thunar. `quitar` solo borra lo que la lleva: un fichero del usuario con el mismo nombre se deja (y se dice).
4. **`quitar` deja el árbol como estaba**, byte a byte, sin carpetas vacías de más:
   - Las carpetas que se crean se apuntan en `<datos>/copyza/integracion-carpetas` y al quitar se borran si quedaron vacías. Así nunca se borra una que el usuario ya tenía.
   - En el registro se borran las claves vacías que quedan (`shell`, la clase), pero solo si están vacías del todo.
5. **Las acciones lanzan `copyza-app` con argumentos** (§6). La instancia única de la Fase 3 hace el resto: si ya hay una ventana, se le manda el pedido y el proceso nuevo sale.
6. **Idioma de los menús**: el del sistema al instalar (`LANG` o la configuración regional). Si se cambia de idioma, se vuelve a lanzar `instalar`.

## 2. Qué se ofrece en cada sistema

| Acción | Qué hace | Linux | macOS | Windows |
|---|---|---|---|---|
| «Copiar con Copyza…» | Abre «Nueva copia» con lo seleccionado y pide el destino | ✓ | ✓ | ✓ |
| «Mover con Copyza…» | Lo mismo, en modo mover | ✓ | ✓ | ✓ |
| «Copiar aquí con Copyza…» | Abre «Nueva copia» hacia esa carpeta | ✓ | ✓ | (es «Pegar» sin ficheros copiados) |
| «Pegar con Copyza» | Copia ya lo copiado en el Explorador; mueve lo cortado | — | — | ✓ |
| «Mover aquí con Copyza» | Mueve ya lo copiado o cortado | — | — | ✓ |
| Ctrl+V del Explorador | Opcional: pega con Copyza | — | — | ✓ |
| Soltar sobre el icono | «Nueva copia» con lo soltado | ✓ (`.desktop`) | Fase 7 | ✓ (el `.exe` o un acceso directo) |

**Por qué «Pegar» solo en Windows.** El portapapeles de ficheros de Windows (`CF_HDROP` con `Preferred DropEffect`) es uno y lo entiende cualquiera. En Linux cada gestor usa el suyo: `x-special/gnome-copied-files`, `application/x-kde-cutselection`… Además, en Wayland un proceso sin ventana con el foco no puede leer el portapapeles. En macOS no hay «cortar» de ficheros en Finder. Por eso en esos dos sistemas el equivalente es «Copiar aquí…»: se elige qué copiar en la ventana.

## 3. Windows

### 3.1 Menú contextual: verbos estáticos en `HKCU\Software\Classes`

| Clase | Verbo | Orden |
|---|---|---|
| `AllFilesystemObjects` (ficheros y carpetas) | `Copyza.Copiar`, `Copyza.Mover` | `"copyza-app.exe" --nueva [--mover] -- "%1"` |
| `Directory\Background` (fondo de una carpeta) | `Copyza.Pegar`, `Copyza.MoverAqui` | `--pegar-en "%V"` (y `--mover`) |
| `Directory`, `Drive` | `Copyza.Pegar` | `--pegar-en "%1"` |

Cada verbo lleva `MUIVerb` (el texto), `Icon`, la marca y `MultiSelectModel=Player`. Con varios elementos seleccionados, el Explorador lanza un proceso por elemento, sin el tope de 15 ni la pregunta de «¿abrir N elementos?». La instancia única los va sumando a la misma «Nueva copia» (cada pedido `--nueva` añade sus orígenes sin repetir).

**Por qué no `IExplorerCommand` ni un controlador `DropTarget`.** Los dos son servidores COM: una DLL dentro del Explorador o un `.exe` registrado como servidor local. Solo hacen falta para dos cosas:
- recibir toda la selección en una llamada, y eso ya lo resuelve la instancia única;
- salir en el primer nivel del menú nuevo de Windows 11, que además exige identidad de paquete (MSIX firmado).

Las dos se dejan para la Fase 7, con el instalador. En Windows 11 los verbos estáticos salen en «Mostrar más opciones» (Mayús+F10).

**Sin consola.** `copyza-app` en release se enlaza como aplicación de ventanas (`windows_subsystem = "windows"`). Si no, cada clic en el menú abría una consola negra. En debug sigue siendo de consola, para ver la salida en los tests.

**`"%V"` en la raíz de una unidad** llega como `"D:\"`, y la comilla final escapada deja `D:"`. `copyza-app` la convierte en `D:\`.

### 3.2 «Pegar con Copyza»: el portapapeles

`copyza-app --pegar-en CARPETA` lee el portapapeles **en el proceso que lanza el Explorador, antes de pasar el pedido** a la instancia que ya corre:
- `CF_HDROP`: las rutas. El formato `DROPFILES` se lee y escribe en Rust puro (`dropfiles.rs`), así que se prueba en los tres sistemas.
- `Preferred DropEffect`: con `MOVE` y sin `COPY`, se cortó, y entonces se mueve.

Con ficheros, el pedido es «copiar ya (o mover) a CARPETA»: como el pegado del Explorador, sin preguntar. Sin ficheros, se abre «Nueva copia» hacia CARPETA.

### 3.3 Sustitución opcional de Ctrl+V

Se activa con `copyza integrar instalar --sustituir-pegado` y viene desactivada:
- `HKCU\Software\Copyza\Integracion\SustituirPegado = 1`;
- el valor `CopyzaPegado` en `HKCU\…\CurrentVersion\Run`, que arranca `copyza-app --pegado-explorador` con la sesión (y `instalar` lo arranca ya).

**Cómo funciona, de forma segura.** El proceso del pegado no tiene ventana ni Slint. Pone un gancho de teclado de **bajo nivel** (`WH_KEYBOARD_LL`). Ese gancho **no se inyecta en el Explorador**: Windows llama a nuestro proceso, y si este tarda (`LowLevelHooksTimeout`) o muere, Windows lo salta. Solo se toma la pulsación si se cumple todo esto:

- es Ctrl+V sin Mayúsculas, Alt ni Windows, y no la generó un programa (`LLKHF_INJECTED`);
- la ventana activa es del Explorador (`CabinetWClass`);
- el foco está en la lista de ficheros (`DirectUIHWND` dentro de `SHELLDLL_DefView`), no en la barra de direcciones, el buscador ni un nombre que se está renombrando;
- hay `CF_HDROP` en el portapapeles.

El gancho solo mira eso y pasa la vista a otro hilo. Ese hilo pregunta al Explorador por COM qué carpeta enseña esa vista:
- `IShellWindows`;
- `IServiceProvider` → `IShellBrowser::QueryActiveShellView`;
- se compara la ventana de la vista (así vale con las pestañas de Windows 11);
- `IFolderView::GetFolder` → `IPersistFolder2` → la ruta.

Con la carpeta, lanza `copyza-app --pegar-en CARPETA`. **Si no puede** (una carpeta virtual como «Este equipo», o cualquier error), **devuelve Ctrl+V** con `SendInput`, marcado como inyectado para que el gancho lo deje pasar, y pega el Explorador. Así nunca se pierde un Ctrl+V.

**Se quita solo.** Cada 5 s el proceso mira `SustituirPegado`. Si ya no está (`quitar`, o `instalar` sin la opción), sale. Matarlo a mano devuelve Ctrl+V al Explorador al instante.

**Por qué así y no de otra forma.**
- El Explorador no tiene un punto del registro para cambiar su pegado. TeraCopy y los demás lo hacen con una DLL que engancha `IFileOperation` dentro del Explorador: justo lo que el encargo descarta.
- La otra opción sin DLL era una tecla global distinta (`RegisterHotKey`), pero eso no sustituye Ctrl+V.
- Ctrl+C no se toca: copiar al portapapeles ya es lo que hace falta. Lo que se sustituye es el pegado.

**Lo que no se prueba en la CI**: el gancho y la parte de COM (hace falta una sesión de escritorio con el Explorador). La CI compila todo y prueba el registro y el portapapeles; el resto está en el protocolo (I3).

## 4. Linux

### 4.1 Comillas

Cada formato tiene las suyas (`comillas.rs`), y las rutas raras se prueban: espacios, `'`, `"`, `$`, `%` y `\`.
- **`.desktop` (Desktop Entry 1.5)**: comillas dobles si hace falta, `\` delante de `"`, `` ` ``, `$` y `\`, y `%` doblado. Después, el escape de cadena del fichero (`\` doblado).
- **Scripts de Nautilus**: comillas simples de `sh`.
- **Nemo**: comillas simples de `sh`, porque GLib parte la línea como una shell, y `Quote=double` para las rutas de `%F`.
- **Thunar**: comillas simples de `sh`, `%` doblado y escape de XML.
- **Extensión de Python**: un literal JSON, que también es un literal de cadena de Python válido.

La ruta de `copyza-app` tiene que ser absoluta, UTF-8 y sin caracteres de control. Si no, `instalar` se niega: un salto de línea rompería el formato.

### 4.2 Nautilus

- **Con nautilus-python** (se busca `libnautilus-python.so`): una extensión en `~/.local/share/nautilus-python/extensions/copyza.py`. Pone las acciones en el primer nivel del menú y «Copiar aquí» en el fondo de la carpeta. Sirve para Nautilus 3 y 4 (`*args`).
- **Sin él**: tres scripts en `~/.local/share/nautilus/scripts/`, que salen en el submenú «Scripts».

No se instalan las dos cosas a la vez: saldrían repetidas.

### 4.3 Dolphin, Thunar y Nemo

- **Dolphin**: `~/.local/share/kio/servicemenus/copyza.desktop` (`MimeType=all/all`, copiar y mover) y `copyza-carpeta.desktop` (`inode/directory`, «Copiar aquí»). Son ejecutables porque KDE 6 no enseña los menús locales que no lo son. Esa ruta vale para KDE 5.85 o posterior y KDE 6.
- **Thunar**: acciones propias en `~/.config/Thunar/uca.xml`. Es un fichero del usuario, y Thunar lo reescribe entero cuando se editan las acciones desde su ventana. Por eso:
  - la marca va en el `unique-id` de cada `<action>`, que Thunar conserva (un comentario lo perdería);
  - se edita como texto, quitando o metiendo solo bloques `<action>…</action>` enteros, y lo demás queda byte a byte;
  - si el usuario no tiene `uca.xml`, Thunar usa el del sistema (`/etc/xdg/Thunar/uca.xml`, con «Abrir terminal aquí»). Crear uno solo con lo nuestro le quitaría esas acciones, así que se parte de una copia del del sistema;
  - al quitar, si lo que queda es esa copia tal cual, se borra y Thunar vuelve a usar el del sistema;
  - si `uca.xml` no tiene `</actions>`, no se toca.
- **Nemo**: tres `.nemo_action` en `~/.local/share/nemo/actions/`. «Copiar aquí» usa `Selection=none` (el fondo) y `%P` (la carpeta actual).

### 4.4 El `.desktop` de la aplicación

`~/.local/share/applications/copyza.desktop`:
- `Exec=copyza-app --nueva -- %F`;
- `MimeType=inode/directory;application/octet-stream;`: así los docks que lo permiten aceptan que se suelten ficheros sobre el icono, y sale «Abrir con → Copyza»;
- `Icon=edit-copy`, del tema, hasta que haya icono propio en la Fase 7.

**Riesgo con `inode/directory`.** En un escritorio sin programa por defecto para las carpetas, el primero que lo declara podría pasar a abrirlas. No se toca `mimeapps.list` (es del usuario). En el protocolo (I4) se comprueba que el doble clic en una carpeta sigue abriendo el gestor de ficheros. Si en algún escritorio no fuera así, se quita `inode/directory` y solo se pierde «Abrir con» sobre carpetas.

No se lanza `update-desktop-database`: los escritorios actuales leen los `.desktop` de `~/.local/share/applications` directamente.

### 4.5 El portal de ficheros

El diálogo de «+ Nueva copia» ya usa el portal: `rfd` 0.18 habla con `org.freedesktop.portal.FileChooser` cargando `libdbus` en tiempo de ejecución, y si no hay portal recurre a zenity. Así que **no hace falta `ashpd`**, que traería otra pila asíncrona y duplicaría zbus. Con eso Copyza ya abre el selector nativo del escritorio (GNOME, KDE…) y, dentro de Flatpak (Fase 7), el que da acceso a las carpetas.

## 5. macOS

**Servicios de Finder** («acciones rápidas»): tres flujos de Automator en `~/Library/Services/<nombre>.workflow`:
- `Contents/Info.plist`, con `NSServices`, Finder como contexto y `public.item` o `public.folder`;
- `Contents/document.wflow`, con una acción «Ejecutar script de shell» que recibe las rutas como argumentos y lanza `copyza-app` en segundo plano (si no, Automator esperaría con la rueda girando a que se cerrara la ventana).

Se generan desde Rust y, tras instalar o quitar, se lanza `pbs -update`.

**Por qué no las otras opciones.**
- **`NSServices` en el `Info.plist` de `Copyza.app`** obliga a la aplicación a atender el servicio por Objective-C (un `servicesProvider` de AppKit) y a existir como paquete.
- **Una Finder Sync Extension** es un `.appex` que tiene que ir firmado dentro del paquete y necesita Xcode.

Las dos son para la Fase 7, con el paquete firmado. Un flujo de Automator no necesita firma ni Xcode. En la CI se valida con `plutil -lint` y se **ejecuta** con `automator -i` contra un `copyza-app` falso que apunta sus argumentos.

**Soltar sobre el icono del Dock.** Se genera ya el `Info.plist` del paquete (`info_plist_paquete`):
- `CFBundleDocumentTypes` con `public.item` y `public.folder`;
- rango `Alternate`, para que el Dock acepte lo que se suelte sin que Copyza pase a ser la aplicación por defecto de nada.

Falta una pieza: macOS entrega lo soltado como un evento de Apple (`application:openURLs:`), no como argumentos, y winit 0.30 no lo expone. Queda para la Fase 7, con un delegado de aplicación propio, junto al paquete `.app`.

## 6. Qué entiende `copyza-app`

| Argumentos | Pedido |
|---|---|
| *(nada)* | enseñar la ventana |
| `ORIGEN... DESTINO` (dos o más) | copiar ya (como hasta ahora) |
| `ORIGEN` (uno solo: soltado sobre el icono) | «Nueva copia» con él |
| `--nueva [--mover] -- ORIGEN...` | «Nueva copia» con los orígenes, en modo copiar o mover, pidiendo el destino; sin orígenes, solo la ventana |
| `--pegar-en CARPETA [--mover]` | Windows con ficheros en el portapapeles: copiar (o mover) ya a CARPETA; si no, «Nueva copia» hacia CARPETA |
| `--pegado-explorador` | el proceso del Ctrl+V (§3.3) |

**Por qué «Nueva copia» y no copiar directamente cuando solo llegan orígenes:** falta el destino, y el diálogo de «Nueva copia» ya tiene la vista previa, los favoritos y los perfiles. Abrir un selector de carpeta suelto daría menos y sería otra ventana.

**Por qué un solo origen va a «Nueva copia» pero dos van a «copiar ya».** `copyza-app A B` ya copiaba A dentro de B, y los scripts y medidas de la Fase 3 lo usan. Lo que cambia es el caso de uno, que antes era un error. Todos los menús usan `--nueva` explícito, así que nunca toman el último elemento como destino.

**La instancia única lleva el pedido.** El protocolo añade una línea `pedido ENCARGO MOVER` antes de las rutas. Una ruta en hexadecimal nunca lleva espacios, así que no hay confusión posible.

## 7. `copyza integrar`

```
copyza integrar instalar [--gestor G]... [--app RUTA] [--sustituir-pegado]
copyza integrar quitar   [--gestor G]...
copyza integrar estado   [--gestor G]...
```

- **Gestores**: `escritorio`, `nautilus`, `dolphin`, `thunar` y `nemo` (Linux), `finder` (macOS) y `explorador` (Windows).
- **Sin `--gestor`**:
  - `instalar` usa los de este sistema que estén en el equipo (el programa en el `PATH`; el `.desktop`, siempre en Linux);
  - `quitar` y `estado` usan todos los de este sistema.
- **`--app`**: por defecto, `copyza-app` junto a `copyza`.
- **Repetir `instalar`** reescribe lo suyo, por ejemplo si `copyza-app` cambió de sitio. `estado` dice si falta algo.
- **Los gestores de ficheros se pueden instalar en cualquier sistema**: son ficheros, y así se prueban.

**Para la Fase 7.** El instalador de cada sistema llamará a `copyza integrar instalar` (o a `copyza_shell::instalar`) y, al desinstalar, a `quitar`.

## 8. Pruebas

Todas en un `HOME` y unas carpetas XDG temporales, o en una clave de pruebas de `HKCU\Software\CopyzaPruebas\…` que se borra al terminar. Nunca en las del usuario.

- **`copyza-shell/tests/ficheros.rs`** (los tres sistemas):
  - instalar todos los gestores de ficheros y quitarlos en un HOME vacío deja el árbol idéntico (contenido, modos y carpetas);
  - con cosas del usuario en las mismas carpetas, incluido un `uca.xml` propio y un fichero con el nombre de uno de Copyza, quedan intactas;
  - instalar dos veces no duplica nada;
  - con el `uca.xml` del sistema, se conserva y al quitar se vuelve a él;
  - con un `uca.xml` reescrito por Thunar (otra sangría y una acción nueva), se quita solo lo nuestro;
  - rutas raras bien citadas en cada formato; rutas relativas o con saltos de línea, rechazadas;
  - permisos de ejecución donde hacen falta;
  - la extensión de Python compila (`ast.parse`) y el `.desktop` pasa `desktop-file-validate` si están;
  - en macOS, `plutil -lint` y Automator ejecutando el servicio.
- **`copyza-shell/tests/explorador.rs`** (Windows):
  - los verbos y sus órdenes;
  - la sustitución del pegado se enciende, se apaga al instalar sin la opción y se quita;
  - un verbo del usuario con el mismo nombre no se toca;
  - `reg query` del árbol de pruebas es igual antes y después;
  - el portapapeles de verdad, de ida y vuelta (solo en la CI, para no tocar el del usuario).
- **`dropfiles.rs`**: `CF_HDROP` de ida y vuelta, ANSI y bloques mal formados.
- **`copyza-cli/tests/integrar.rs`**: la orden entera con un HOME temporal: instalar, estado, quitar y árbol igual.
- **`copyza-app`**: argumentos nuevos (`argumentos.rs`) y el pedido de ida y vuelta por la instancia única (`tests/instancia.rs`).

Lo que no se puede probar sin un escritorio con el explorador de verdad está en el [protocolo](../benchmarks/protocolo.md), caso 8:
- que los menús salen;
- el Ctrl+V del Explorador;
- soltar sobre el icono;
- el «Abrir con».
