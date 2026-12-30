param(
  [string]$ExtensionId = $(if ($env:BATON_EXTENSION_ID) { $env:BATON_EXTENSION_ID } else { "" }),
  [string]$BatonBin,
  [string]$BatonHome = $(if ($env:BATON_HOME) { $env:BATON_HOME } else { Join-Path $env:USERPROFILE ".baton" }),
  [string]$InstallDir,
  [switch]$OpenStore
)

$ErrorActionPreference = "Stop"
if (-not $ExtensionId) {
  throw "extension id is required; pass -ExtensionId <id>"
}
if (-not $BatonBin) {
  $BatonBin = (Get-Command baton -ErrorAction Stop).Source
}
if (-not $InstallDir) {
  $InstallDir = Join-Path $BatonHome "native-host"
}
New-Item -ItemType Directory -Force -Path $BatonHome | Out-Null
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$secrets = Join-Path $BatonHome "secrets.env"
if (-not (Test-Path $secrets)) {
  New-Item -ItemType File -Force -Path $secrets | Out-Null
}

$wrapper = Join-Path $InstallDir "baton-native-host.cmd"
$lines = New-Object System.Collections.Generic.List[string]
$lines.Add("@echo off")
$lines.Add(("set `"BATON_HOME={0}`"" -f $BatonHome.Replace("%", "%%")))
$lines.Add(("set `"PATH={0}`"" -f $env:PATH.Replace("%", "%%")))
foreach ($name in @(
  "CLAUDE_CONFIG_DIR",
  "CODEX_HOME",
  "CURSOR_HOME",
  "GROK_HOME",
  "GEMINI_HOME",
  "XDG_CONFIG_HOME",
  "OPENCODE_BIN",
  "BATON_OPENCODE_BIN"
)) {
  $value = [Environment]::GetEnvironmentVariable($name)
  if ($value) {
    $lines.Add(("set `"{0}={1}`"" -f $name, $value.Replace("%", "%%")))
  }
}
$lines.Add(("`"{0}`" native-host %*" -f $BatonBin))
Set-Content -Encoding ASCII -Path $wrapper -Value $lines
Write-Output "installed $wrapper"

$manifestPath = Join-Path $InstallDir "com.baton.host.json"
$manifest = @{
  name = "com.baton.host"
  description = "Baton native messaging host"
  path = $wrapper
  type = "stdio"
  allowed_origins = @("chrome-extension://$ExtensionId/")
} | ConvertTo-Json -Compress
Set-Content -Encoding ASCII $manifestPath $manifest
Write-Output "installed $manifestPath"

# User-level keys only. Each browser checks its own vendor key; writing an
# unused key costs nothing and needs no administrator rights.
$keys = @(
  "HKCU:\Software\Google\Chrome\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\Google\ChromeForTesting\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\Chromium\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\Vivaldi\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\Arc\NativeMessagingHosts\com.baton.host"
)
foreach ($key in $keys) {
  New-Item -Path $key -Force | Out-Null
  Set-ItemProperty -Path $key -Name "(default)" -Value $manifestPath
  Write-Output "registered $key"
}

$storeUrl = "https://chromewebstore.google.com/detail/$ExtensionId"
Write-Output "Chrome Web Store: $storeUrl"
# $env:BATON_NO_STORE_OPEN=1 prints the URL without launching a browser.
if ($OpenStore -and -not $env:BATON_NO_STORE_OPEN) {
  Start-Process $storeUrl
}
