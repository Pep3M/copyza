// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS: Servicios de Finder («acciones rápidas», fase4 §5).
//!
//! Cada servicio es un flujo de Automator (`~/Library/Services/X.workflow`)
//! con una sola acción «Ejecutar script de shell» que lanza `copyza-app`
//! con las rutas como argumentos. No hace falta firmar nada ni Xcode: son dos
//! listas de propiedades de texto. La alternativa, `NSServices` en el
//! `Info.plist` de `Copyza.app`, obliga a la aplicación a atender el servicio
//! por Objective-C (un proveedor de servicios de AppKit), y una Finder Sync
//! Extension tiene que ir firmada dentro del paquete: las dos quedan para la
//! Fase 7, con el paquete firmado.
//!
//! También se genera aquí el `Info.plist` del paquete ([`info_plist_paquete`])
//! con `CFBundleDocumentTypes`, para soltar ficheros sobre el icono del Dock.

use crate::comillas::{sh, xml};
use crate::ficheros::Fichero;
use crate::{Entorno, Error, MARCA, Textos};

/// Los tres servicios: copiar y mover lo seleccionado, y copiar a una
/// carpeta.
pub fn servicios(e: &Entorno) -> Result<Vec<Fichero>, Error> {
    let app = sh(e.app_texto()?);
    let t = Textos::de(e.idioma);
    let carpeta = e.home.join("Library/Services");
    let mut v = Vec::new();
    for (nombre, args, solo_carpetas) in [
        (t.copiar, r#"--nueva -- "$@""#, false),
        (t.mover, r#"--nueva --mover -- "$@""#, false),
        (t.aqui, r#"--pegar-en "$1""#, true),
    ] {
        let flujo = carpeta.join(format!("{nombre}.workflow/Contents"));
        // En segundo plano: si Copyza no estaba abierto, este proceso es la
        // ventana, y Automator esperaría (con la rueda girando) a que se cerrara.
        let script = format!("# {MARCA}\n{app} {args} >/dev/null 2>&1 &\n");
        v.push(Fichero::nuevo(
            flujo.join("Info.plist"),
            info_plist_servicio(nombre, solo_carpetas),
            false,
        ));
        v.push(Fichero::nuevo(
            flujo.join("document.wflow"),
            documento(&script, solo_carpetas),
            false,
        ));
    }
    Ok(v)
}

/// Que macOS vuelva a leer los servicios (`pbs -update`). Sin él, aparecen
/// al cabo de un rato o al volver a entrar en la sesión.
pub fn refrescar(e: &Entorno) {
    if e.refrescar && cfg!(target_os = "macos") {
        let _ = std::process::Command::new("/System/Library/CoreServices/pbs")
            .arg("-update")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

const CABECERA: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
"#;

fn info_plist_servicio(nombre: &str, solo_carpetas: bool) -> String {
    let tipo = if solo_carpetas {
        "public.folder"
    } else {
        "public.item"
    };
    format!(
        r#"{CABECERA}<dict>
	<key>{MARCA}</key>
	<true/>
	<key>NSServices</key>
	<array>
		<dict>
			<key>NSIconName</key>
			<string>NSActionTemplate</string>
			<key>NSMenuItem</key>
			<dict>
				<key>default</key>
				<string>{nombre}</string>
			</dict>
			<key>NSMessage</key>
			<string>runWorkflowAsService</string>
			<key>NSRequiredContext</key>
			<dict>
				<key>NSApplicationIdentifier</key>
				<string>com.apple.finder</string>
			</dict>
			<key>NSSendFileTypes</key>
			<array>
				<string>{tipo}</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#,
        nombre = xml(nombre),
    )
}

/// El flujo: «Ejecutar script de shell» con la entrada como argumentos
/// (`inputMethod` 1), que recibe ficheros o carpetas de Finder y no devuelve
/// nada.
fn documento(script: &str, solo_carpetas: bool) -> String {
    let entrada = if solo_carpetas {
        "com.apple.Automator.fileSystemObject.folder"
    } else {
        "com.apple.Automator.fileSystemObject"
    };
    format!(
        r#"{CABECERA}<dict>
	<key>AMApplicationBuild</key>
	<string>521.1</string>
	<key>AMApplicationVersion</key>
	<string>2.10</string>
	<key>AMDocumentVersion</key>
	<string>2</string>
	<key>actions</key>
	<array>
		<dict>
			<key>action</key>
			<dict>
				<key>AMAccepts</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Optional</key>
					<true/>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>AMActionVersion</key>
				<string>2.0.3</string>
				<key>AMApplication</key>
				<array>
					<string>Automator</string>
				</array>
				<key>AMParameterProperties</key>
				<dict>
					<key>COMMAND_STRING</key>
					<dict/>
					<key>CheckedForUserDefaultShell</key>
					<dict/>
					<key>inputMethod</key>
					<dict/>
					<key>shell</key>
					<dict/>
					<key>source</key>
					<dict/>
				</dict>
				<key>AMProvides</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>ActionBundlePath</key>
				<string>/System/Library/Automator/Run Shell Script.action</string>
				<key>ActionName</key>
				<string>Run Shell Script</string>
				<key>ActionParameters</key>
				<dict>
					<key>COMMAND_STRING</key>
					<string>{script}</string>
					<key>CheckedForUserDefaultShell</key>
					<true/>
					<key>inputMethod</key>
					<integer>1</integer>
					<key>shell</key>
					<string>/bin/sh</string>
					<key>source</key>
					<string></string>
				</dict>
				<key>BundleIdentifier</key>
				<string>com.apple.RunShellScript</string>
				<key>CFBundleVersion</key>
				<string>2.0.3</string>
				<key>CanShowSelectedItemsWhenRun</key>
				<false/>
				<key>CanShowWhenRun</key>
				<true/>
				<key>Category</key>
				<array>
					<string>AMCategoryUtilities</string>
				</array>
				<key>Class Name</key>
				<string>RunShellScriptAction</string>
				<key>InputUUID</key>
				<string>6A0C5D52-5C66-4D8A-9C1E-0C0F2A3B4D01</string>
				<key>Keywords</key>
				<array>
					<string>Shell</string>
					<string>Script</string>
				</array>
				<key>OutputUUID</key>
				<string>6A0C5D52-5C66-4D8A-9C1E-0C0F2A3B4D02</string>
				<key>UUID</key>
				<string>6A0C5D52-5C66-4D8A-9C1E-0C0F2A3B4D03</string>
				<key>UnlocalizedApplications</key>
				<array>
					<string>Automator</string>
				</array>
				<key>arguments</key>
				<dict/>
				<key>isViewVisible</key>
				<integer>1</integer>
				<key>location</key>
				<string>300.000000:250.000000</string>
				<key>nibPath</key>
				<string>/System/Library/Automator/Run Shell Script.action/Contents/Resources/Base.lproj/main.nib</string>
			</dict>
			<key>isViewVisible</key>
			<integer>1</integer>
		</dict>
	</array>
	<key>connectors</key>
	<dict/>
	<key>workflowMetaData</key>
	<dict>
		<key>applicationBundleIDsByPath</key>
		<dict/>
		<key>applicationPaths</key>
		<array/>
		<key>inputTypeIdentifier</key>
		<string>{entrada}</string>
		<key>outputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>presentationMode</key>
		<integer>15</integer>
		<key>processesInput</key>
		<false/>
		<key>serviceApplicationBundleID</key>
		<string>com.apple.finder</string>
		<key>serviceApplicationPath</key>
		<string>/System/Library/CoreServices/Finder.app</string>
		<key>serviceInputTypeIdentifier</key>
		<string>{entrada}</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceProcessesInput</key>
		<false/>
		<key>systemImageName</key>
		<string>NSActionTemplate</string>
		<key>useAutomaticInputType</key>
		<false/>
		<key>workflowTypeIdentifier</key>
		<string>com.apple.Automator.servicesMenu</string>
	</dict>
</dict>
</plist>
"#,
        script = xml(script),
    )
}

/// `Contents/Info.plist` de `Copyza.app` (el paquete de la Fase 7, que lo saca
/// con `copyza distribucion info-plist`; el icono va en
/// `Contents/Resources/Copyza.icns`).
/// `CFBundleDocumentTypes` con `public.item` y `public.folder` en rango
/// `Alternate`: el Dock acepta que se suelte cualquier cosa sobre el icono,
/// pero Copyza nunca pasa a ser la aplicación por defecto de nada.
pub fn info_plist_paquete(version: &str) -> String {
    format!(
        r#"{CABECERA}<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>es</string>
	<key>CFBundleDisplayName</key>
	<string>Copyza</string>
	<key>CFBundleExecutable</key>
	<string>copyza-app</string>
	<key>CFBundleIconFile</key>
	<string>Copyza</string>
	<key>CFBundleIdentifier</key>
	<string>io.github.pep3m.copyza</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>Copyza</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>CFBundleDocumentTypes</key>
	<array>
		<dict>
			<key>CFBundleTypeName</key>
			<string>Ficheros y carpetas</string>
			<key>CFBundleTypeRole</key>
			<string>Viewer</string>
			<key>LSHandlerRank</key>
			<string>Alternate</string>
			<key>LSItemContentTypes</key>
			<array>
				<string>public.item</string>
				<string>public.folder</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#,
        version = xml(version),
    )
}
