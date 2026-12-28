param(
  [string]$ExtensionId = $(if ($env:BATON_EXTENSION_ID) { $env:BATON_EXTENSION_ID } else { "" }),
  [string]$BatonBin,
  [string]$BatonHome = $(if ($env:BATON_HOME) { $env:BATON_HOME } else { Join-Path $env:USERPROFILE ".baton" }),
  [string]$InstallDir = $(if ($env:BATON_INSTALL_DIR) { $env:BATON_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Baton\bin" }),
  [string]$Version = $(if ($env:BATON_VERSION) { $env:BATON_VERSION } else { "latest" }),
  [switch]$OpenStore
)

$ErrorActionPreference = "Stop"
$Repo = if ($env:BATON_REPO) { $env:BATON_REPO } else { "billy-enrizky/baton" }
$RawBase = if ($env:BATON_RAW_BASE) { $env:BATON_RAW_BASE } else { "https://raw.githubusercontent.com/$Repo/main" }
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("baton-helper-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TempDir | Out-Null

try {
  if (-not $BatonBin) {
    $Installer = Join-Path $TempDir "install.ps1"
    Invoke-WebRequest -Uri "$RawBase/install.ps1" -OutFile $Installer -UseBasicParsing
    & $Installer -Version $Version -InstallDir $InstallDir
    $BatonBin = Join-Path $InstallDir "baton.exe"
  }
  if (-not (Test-Path $BatonBin)) {
    throw "baton executable not found at $BatonBin"
  }

  if (-not $ExtensionId) {
    try {
      $Cws = Invoke-RestMethod -Uri "$RawBase/extension/cws.json" -UseBasicParsing
      if ($Cws.extensionId) { $ExtensionId = [string]$Cws.extensionId }
    } catch {
    }
  }
  if (-not $ExtensionId) {
    throw "extension id is required; pass -ExtensionId <id> (the Baton tab shows it on the helper screen)"
  }

  $NativeInstaller = Join-Path $TempDir "native-install.ps1"
  Invoke-WebRequest -Uri "$RawBase/extension/native/install.ps1" -OutFile $NativeInstaller -UseBasicParsing
  $Arguments = @{
    ExtensionId = $ExtensionId
    BatonBin = $BatonBin
    BatonHome = $BatonHome
    InstallDir = (Join-Path $BatonHome "native-host")
  }
  if ($OpenStore) { $Arguments.OpenStore = $true }
  & $NativeInstaller @Arguments
} finally {
  Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
}
