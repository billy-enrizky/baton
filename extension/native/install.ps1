param(
  [Parameter(Mandatory = $true)][string]$ExtensionId,
  [string]$BatonBin,
  [string]$BatonHome = $(if ($env:BATON_HOME) { $env:BATON_HOME } else { Join-Path $env:USERPROFILE ".baton" }),
  [string]$InstallDir
)

$ErrorActionPreference = "Stop"
if (-not $BatonBin) {
  $BatonBin = (Get-Command baton -ErrorAction Stop).Source
}
if (-not $InstallDir) {
  $InstallDir = Join-Path $BatonHome "native-host"
}
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

$wrapper = Join-Path $InstallDir "baton-native-host.cmd"
"@echo off`r`nset BATON_HOME=$BatonHome`r`n`"$BatonBin`" native-host" | Set-Content -Encoding ASCII $wrapper

$manifestPath = Join-Path $InstallDir "com.baton.host.json"
$manifest = @{
  name = "com.baton.host"
  description = "Baton native messaging host"
  path = $wrapper
  type = "stdio"
  allowed_origins = @("chrome-extension://$ExtensionId/")
} | ConvertTo-Json -Compress
Set-Content -Encoding ASCII $manifestPath $manifest

$keys = @(
  "HKCU:\Software\Google\Chrome\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\Google\ChromeForTesting\NativeMessagingHosts\com.baton.host",
  "HKCU:\Software\Chromium\NativeMessagingHosts\com.baton.host"
)
foreach ($key in $keys) {
  New-Item -Path $key -Force | Out-Null
  Set-ItemProperty -Path $key -Name "(default)" -Value $manifestPath
  Write-Output "registered $key"
}
