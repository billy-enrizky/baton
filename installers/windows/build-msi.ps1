param(
  [Parameter(Mandatory = $true)][string]$Target,
  [Parameter(Mandatory = $true)][string]$BatonExe,
  [Parameter(Mandatory = $true)][string]$ExtensionId,
  [Parameter(Mandatory = $true)][string]$Version,
  [string]$Output = "Baton-Windows-x64.msi"
)

$ErrorActionPreference = "Stop"

if ($Target -ne "x86_64-pc-windows-msvc") {
  throw "unsupported Windows target: $Target"
}
if ($ExtensionId -notmatch '^[a-p]{32}$') {
  throw "extension id must be 32 letters a-p"
}
$versionMatch = [regex]::Match($Version, '^\d+\.\d+\.\d+')
if (-not $versionMatch.Success) {
  throw "version must start with three numeric components, got $Version"
}
$msiVersion = $versionMatch.Value
if (-not (Test-Path -LiteralPath $BatonExe -PathType Leaf)) {
  throw "baton executable not found: $BatonExe"
}

$candlePath = $null
$candleCommand = Get-Command candle.exe -ErrorAction SilentlyContinue
if ($candleCommand) {
  $candlePath = $candleCommand.Source
}
if (-not $candlePath) {
  foreach ($candidate in @(
      "${env:ProgramFiles(x86)}\WiX Toolset v3.14\bin\candle.exe",
      "${env:ProgramFiles}\WiX Toolset v3.14\bin\candle.exe",
      "${env:ProgramFiles(x86)}\WiX Toolset v3.11\bin\candle.exe"
    )) {
    if (Test-Path -LiteralPath $candidate -PathType Leaf) {
      $candlePath = $candidate
      break
    }
  }
}
if (-not $candlePath) {
  throw "WiX Toolset v3 candle.exe was not found; install WiX Toolset 3.14"
}
$lightPath = Join-Path (Split-Path -Parent $candlePath) "light.exe"
if (-not (Test-Path -LiteralPath $lightPath -PathType Leaf)) {
  throw "WiX Toolset v3 light.exe was not found beside $candlePath"
}

$stage = Join-Path ([System.IO.Path]::GetTempPath()) ("baton-msi-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $stage | Out-Null
try {
  $stagedExe = Join-Path $stage "baton.exe"
  Copy-Item -LiteralPath $BatonExe -Destination $stagedExe

  $stagedWrapper = Join-Path $stage "baton-native-host.cmd"
  $wrapperLines = @(
    "@echo off",
    "if not defined BATON_HOME set `"BATON_HOME=%USERPROFILE%\.baton`"",
    "set `"PATH=%USERPROFILE%\.local\bin;%USERPROFILE%\.bun\bin;%APPDATA%\npm;%PATH%`"",
    "`"%~dp0baton.exe`" native-host %*"
  )
  Set-Content -Encoding ASCII -Path $stagedWrapper -Value $wrapperLines

  $stagedManifest = Join-Path $stage "com.baton.host.json"
  $manifest = @{
    name = "com.baton.host"
    description = "Baton native messaging host"
    path = "baton-native-host.cmd"
    type = "stdio"
    allowed_origins = @("chrome-extension://$ExtensionId/")
  } | ConvertTo-Json -Compress
  Set-Content -Encoding ASCII -Path $stagedManifest -Value $manifest

  $wxs = Join-Path $PSScriptRoot "Baton.wxs"
  $wixobj = Join-Path $stage "Baton.wixobj"
  & $candlePath -nologo -arch x64 `
    "-dVersion=$msiVersion" `
    "-dBatonExe=$stagedExe" `
    "-dWrapperCmd=$stagedWrapper" `
    "-dManifestJson=$stagedManifest" `
    "-out=$wixobj" `
    $wxs
  if ($LASTEXITCODE -ne 0) {
    throw "candle failed with exit code $LASTEXITCODE"
  }
  & $lightPath -nologo -out $Output $wixobj
  if ($LASTEXITCODE -ne 0) {
    throw "light failed with exit code $LASTEXITCODE"
  }
} finally {
  Remove-Item -Recurse -Force -LiteralPath $stage -ErrorAction SilentlyContinue
}

Write-Output "built $Output"
