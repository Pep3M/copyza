# Zip portable y MSI de Windows (fase7 §2). Lo lanza release.yml; también
# sirve a mano en un Windows con .NET (para WiX 5).
#
#   empaquetado\windows\paquetes.ps1 -Version 0.9.0-beta.1 -Arq x86_64 `
#       -Binarios target\x86_64-pc-windows-msvc\distribucion -Salida dist
#
# Arq: x86_64 o aarch64. Binarios: carpeta con copyza.exe y copyza-app.exe
# (ya firmados, si hay firma).
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [ValidateSet('x86_64', 'aarch64')] [string] $Arq,
    [Parameter(Mandatory)] [string] $Binarios,
    [Parameter(Mandatory)] [string] $Salida
)
$ErrorActionPreference = 'Stop'
$aqui = $PSScriptRoot
$repo = (Resolve-Path "$aqui\..\..").Path
New-Item -ItemType Directory -Force $Salida | Out-Null
$Salida = (Resolve-Path $Salida).Path
$Binarios = (Resolve-Path $Binarios).Path
$nombre = "copyza-$Version-windows-$Arq"
$trabajo = Join-Path ([IO.Path]::GetTempPath()) "copyza-paquetes-$PID"
Remove-Item -Recurse -Force $trabajo -ErrorAction SilentlyContinue
New-Item -ItemType Directory $trabajo | Out-Null

# --- Zip portable ---
$portable = Join-Path $trabajo $nombre
New-Item -ItemType Directory $portable | Out-Null
Copy-Item "$Binarios\copyza.exe", "$Binarios\copyza-app.exe" $portable
Copy-Item "$repo\LICENSE" "$portable\LICENSE.txt"
Copy-Item "$repo\README.md", "$repo\CHANGELOG.md" $portable
# Sin BOM ni CRLF raros: Copyza lo lee con trim().
[IO.File]::WriteAllText("$portable\copyza-instalacion", "portable`n")
Compress-Archive -Path $portable -DestinationPath "$Salida\$nombre.zip" -Force
Write-Host "hecho: $nombre.zip"

# --- MSI ---
$msiBin = Join-Path $trabajo 'msi'
New-Item -ItemType Directory $msiBin | Out-Null
Copy-Item "$Binarios\copyza.exe", "$Binarios\copyza-app.exe" $msiBin
[IO.File]::WriteAllText("$msiBin\copyza-instalacion", "msi`n")
$versionMsi = (& "$Binarios\copyza.exe" distribucion version-msi $Version).Trim()
if ($LASTEXITCODE -ne 0) { throw "versión no válida para MSI: $Version" }

# La licencia en RTF (la pide Windows Installer para enseñarla): texto llano
# con los caracteres especiales escapados.
$texto = Get-Content -Raw "$repo\LICENSE"
$rtf = $texto.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}') -replace "`r?`n", "\par`r`n"
[IO.File]::WriteAllText("$trabajo\LICENSE.rtf", "{\rtf1\ansi\deff0{\fonttbl{\f0 Consolas;}}\f0\fs18 $rtf}")

$arqWix = @{ 'x86_64' = 'x64'; 'aarch64' = 'arm64' }[$Arq]
if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
    # WiX 5 (MS-RL, sin la cuota de mantenimiento de WiX 6).
    dotnet tool install --global wix --version 5.0.2
    $env:PATH += ";$env:USERPROFILE\.dotnet\tools"
}
wix extension add -g WixToolset.Util.wixext/5.0.2
wix extension add -g WixToolset.UI.wixext/5.0.2
# Interfaz estándar (WixUI_Minimal) en español: la de WixToolset.UI.wixext.
wix build "$aqui\copyza.wxs" -arch $arqWix -culture es-ES -ext WixToolset.Util.wixext -ext WixToolset.UI.wixext `
    -d "Version=$versionMsi" -d "Binarios=$msiBin" -d "Recursos=$repo\empaquetado\icono" `
    -d "Licencia=$trabajo\LICENSE.rtf" -o "$Salida\$nombre.msi"
if ($LASTEXITCODE -ne 0) { throw 'wix build falló' }
Write-Host "hecho: $nombre.msi (versión de MSI $versionMsi)"
Remove-Item -Recurse -Force $trabajo
