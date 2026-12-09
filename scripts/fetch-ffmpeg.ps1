# Descarga ffmpeg + ffprobe (con sus DLL) para empaquetarlos junto a OrganiCursos en Windows,
# verificando su SHA-256 antes de usarlos. Equivale a scripts/fetch-ffmpeg.sh.
#
#   .\scripts\fetch-ffmpeg.ps1 -Platform windows-x86_64 -Destination target\ffmpeg\windows-x86_64
#
# Resultado: <Destination>\bin\ffmpeg.exe, ffprobe.exe, *.dll y <Destination>\LICENSE-ffmpeg.txt
# Fuente: compilaciones LGPL "shared" de BtbN/FFmpeg-Builds, rama estable más reciente.
param(
  [Parameter(Mandatory = $true)]
  [ValidateSet("windows-x86_64", "windows-aarch64")]
  [string]$Platform,
  [Parameter(Mandatory = $true)]
  [string]$Destination,
  [string]$Branch = $env:FFMPEG_BRANCH
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$plat = @{ "windows-x86_64" = "win64"; "windows-aarch64" = "winarm64" }[$Platform]
$base = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest"

# Todo lo descargado va a una carpeta nueva y vacía; aquí no se ejecuta nada de ella.
$work = Join-Path ([IO.Path]::GetTempPath()) ("organicursos-ffmpeg-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $work | Out-Null
try {
  $sums = Join-Path $work "checksums.sha256"
  Invoke-WebRequest -Uri "$base/checksums.sha256" -OutFile $sums -UseBasicParsing
  $lines = Get-Content $sums

  $asset = $null
  if ($Branch) {
    $candidate = "ffmpeg-n$Branch-latest-$plat-lgpl-shared-$Branch.zip"
    if ($lines | Where-Object { $_.EndsWith($candidate) }) { $asset = $candidate }
  }
  if (-not $asset) {
    # La rama estable más reciente (nX.Y) publicada para esta plataforma.
    $found = foreach ($line in $lines) {
      if ($line -match "(ffmpeg-n(\d+)\.(\d+)-latest-$plat-lgpl-shared-\d+\.\d+\.zip)$") {
        [pscustomobject]@{ Name = $Matches[1]; Major = [int]$Matches[2]; Minor = [int]$Matches[3] }
      }
    }
    $latest = $found | Sort-Object Major, Minor | Select-Object -Last 1
    if ($latest) { $asset = $latest.Name }
  }
  if (-not $asset) { throw "No se encontró una compilación estable de FFmpeg para $plat." }
  Write-Host "==> FFmpeg: $asset"

  $expectedLine = $lines | Where-Object { $_.EndsWith($asset) } | Select-Object -First 1
  $expected = ($expectedLine -split '\s+')[0].ToLowerInvariant()
  $zip = Join-Path $work $asset
  Invoke-WebRequest -Uri "$base/$asset" -OutFile $zip -UseBasicParsing
  $actual = (Get-FileHash -Algorithm SHA256 -Path $zip).Hash.ToLowerInvariant()
  if (-not $expected -or $expected -ne $actual) {
    throw "La suma SHA-256 de $asset no coincide; descarga descartada."
  }

  $extracted = Join-Path $work "x"
  Expand-Archive -Path $zip -DestinationPath $extracted
  $root = Get-ChildItem -Path $extracted -Directory | Select-Object -First 1
  $srcBin = Join-Path $root.FullName "bin"

  New-Item -ItemType Directory -Force -Path $Destination | Out-Null
  $bin = Join-Path $Destination "bin"
  if (Test-Path $bin) { Remove-Item -Recurse -Force $bin }
  New-Item -ItemType Directory -Force -Path $bin | Out-Null
  Copy-Item (Join-Path $srcBin "ffmpeg.exe"), (Join-Path $srcBin "ffprobe.exe") -Destination $bin
  # Las DLL de FFmpeg viven junto a los .exe (ffplay y SDL no hacen falta).
  Get-ChildItem -Path $srcBin -Filter "*.dll" |
    Where-Object { $_.Name -notlike "SDL*" } |
    Copy-Item -Destination $bin

  $license = Join-Path $Destination "LICENSE-ffmpeg.txt"
  $upstream = Join-Path $root.FullName "LICENSE.txt"
  if (Test-Path $upstream) { Copy-Item $upstream $license } else { Set-Content -Path $license -Value "" -Encoding UTF8 }
  Add-Content -Path $license -Encoding UTF8 -Value @(
    "",
    "-----",
    "FFmpeg $asset (https://github.com/BtbN/FFmpeg-Builds), compilación LGPL.",
    "OrganiCursos lo ejecuta como programa independiente. Código fuente de FFmpeg:",
    "https://ffmpeg.org/download.html"
  )
  Write-Host "==> Listo en $Destination"
}
finally {
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
