# Paquetes de Windows con todo incluido (FFmpeg va dentro: no hay que instalar códecs).
#
#   ENTREGA\OrganiCursos-<versión>-Windows-<arq>-Setup.exe     instalador (sin permisos de admin)
#   ENTREGA\OrganiCursos-<versión>-Windows-<arq>-Portable.zip  descomprimir y abrir (ideal en USB)
#
#   powershell -ExecutionPolicy Bypass -File .\scripts\build-windows-release.ps1 [-SkipTests]
#
# Necesita Rust (MSVC) e Inno Setup 6.3+ para el instalador (winget install JRSoftware.InnoSetup).
# Variables opcionales: FFMPEG_DIR (FFmpeg ya preparado con fetch-ffmpeg.ps1).
param(
  [switch]$SkipTests
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$Version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
  Select-Object -First 1).Matches[0].Groups[1].Value
if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") {
  $Arch = "aarch64"; $ArchLabel = "arm64"
} else {
  $Arch = "x86_64"; $ArchLabel = "x64"
}
$Target = "$Arch-pc-windows-msvc"
$FfPlatform = "windows-$Arch"

if (-not $SkipTests) {
  Write-Host "==> Pruebas..."
  cargo test --locked
  if ($LASTEXITCODE -ne 0) { throw "Fallaron las pruebas." }
}

Write-Host "==> Compilando OrganiCursos $Version ($Target, release)..."
cargo build --release --locked --bin organicursos --target $Target
if ($LASTEXITCODE -ne 0) { throw "Falló la compilación." }

$FfDir = $env:FFMPEG_DIR
if (-not $FfDir) { $FfDir = Join-Path $Root "target\ffmpeg\$FfPlatform" }
if (-not (Test-Path (Join-Path $FfDir "bin\ffmpeg.exe")) -or -not (Test-Path (Join-Path $FfDir "bin\ffprobe.exe"))) {
  Write-Host "==> Preparando FFmpeg para $FfPlatform..."
  & (Join-Path $PSScriptRoot "fetch-ffmpeg.ps1") -Platform $FfPlatform -Destination $FfDir
}

$Work = Join-Path $Root "target\windows-package"
if (Test-Path $Work) { Remove-Item -Recurse -Force $Work }
$Stage = Join-Path $Work "OrganiCursos"
New-Item -ItemType Directory -Force -Path (Join-Path $Stage "bin") | Out-Null

Copy-Item "target\$Target\release\organicursos.exe" (Join-Path $Stage "OrganiCursos.exe")
Copy-Item (Join-Path $FfDir "bin\*") (Join-Path $Stage "bin")
Copy-Item LICENSE, EULA.md, README.md, THIRD-PARTY-NOTICES.md, "assets\fonts\Inter-OFL-LICENSE.txt" $Stage
Copy-Item (Join-Path $FfDir "LICENSE-ffmpeg.txt") $Stage

$Out = Join-Path $Root "ENTREGA"
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Produced = @()

# ── Portable (.zip): guarda la biblioteca junto al programa ─────────────────────────────
$PortableName = "OrganiCursos-$Version-Windows-$ArchLabel-Portable"
$Portable = Join-Path $Work $PortableName
Copy-Item -Recurse $Stage $Portable
Set-Content -Path (Join-Path $Portable ".organicursos-portable") -Value "portable-mode=1" -Encoding ASCII
$Zip = Join-Path $Out "$PortableName.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path $Portable -DestinationPath $Zip -CompressionLevel Optimal
$Produced += $Zip
Write-Host "==> Portable: $Zip"

# ── Instalador (Inno Setup) ─────────────────────────────────────────────────────────────
$Iscc = (Get-Command iscc.exe -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
if (-not $Iscc) {
  foreach ($dir in @("${env:ProgramFiles(x86)}\Inno Setup 6", "$env:ProgramFiles\Inno Setup 6", "$env:LOCALAPPDATA\Programs\Inno Setup 6")) {
    if ($dir -and (Test-Path (Join-Path $dir "ISCC.exe"))) { $Iscc = Join-Path $dir "ISCC.exe"; break }
  }
}
if ($Iscc) {
  $Iss = Join-Path $Root "packaging\windows\organicursos.iss"
  & $Iscc "/DAppVersion=$Version" "/DArch=$Arch" "/DArchLabel=$ArchLabel" "/DStageDir=$Stage" "/DOutputDir=$Out" "/DRepoRoot=$Root" $Iss
  if ($LASTEXITCODE -ne 0) { throw "Inno Setup no pudo crear el instalador." }
  $Setup = Join-Path $Out "OrganiCursos-$Version-Windows-$ArchLabel-Setup.exe"
  $Produced += $Setup
  Write-Host "==> Instalador: $Setup"
} else {
  Write-Host "(sin Inno Setup: se omite el instalador; instala con: winget install JRSoftware.InnoSetup)"
}

$Sums = foreach ($file in $Produced) {
  "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 -Path $file).Hash.ToLowerInvariant(), (Split-Path $file -Leaf)
}
Set-Content -Path (Join-Path $Out "SHA256SUMS-windows-$ArchLabel.txt") -Value $Sums -Encoding ASCII
Write-Host "==> Listo."
