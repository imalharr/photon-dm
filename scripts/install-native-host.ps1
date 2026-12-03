#Requires -Version 5.1
<#
.SYNOPSIS
  Registers Photon's native messaging host (photon-host.exe) for Chrome, Edge, Brave, and Firefox on Windows.
#>
param(
    [string]$HostBinary = (Join-Path $PSScriptRoot "..\photon-host.exe"),
    [string]$ChromeExtensionId = ""
)

$ErrorActionPreference = "Stop"
$HostName = "io.github.imalharr.photon"
$ResolvedHost = (Resolve-Path $HostBinary).Path
$ManifestDir = Join-Path $env:LOCALAPPDATA "Photon\NativeMessagingHosts"
New-Item -ItemType Directory -Force -Path $ManifestDir | Out-Null

# Firefox manifest
$FirefoxManifestPath = Join-Path $ManifestDir "$HostName.firefox.json"
$FirefoxManifest = @{
    name               = $HostName
    description        = "Photon Download Manager native messaging host"
    path               = $ResolvedHost
    type               = "stdio"
    allowed_extensions = @("photon@imalharr.github.io")
} | ConvertTo-Json -Depth 4
Set-Content -Path $FirefoxManifestPath -Value $FirefoxManifest -Encoding UTF8

$FirefoxRegPath = "HKCU:\Software\Mozilla\NativeMessagingHosts\$HostName"
New-Item -Path $FirefoxRegPath -Force | Out-Null
Set-ItemProperty -Path $FirefoxRegPath -Name "(Default)" -Value $FirefoxManifestPath

# Chromium-based browsers (Chrome, Edge, Brave)
if ($ChromeExtensionId -ne "") {
    $ChromeManifestPath = Join-Path $ManifestDir "$HostName.chrome.json"
    $ChromeManifest = @{
        name            = $HostName
        description     = "Photon Download Manager native messaging host"
        path            = $ResolvedHost
        type            = "stdio"
        allowed_origins = @("chrome-extension://$ChromeExtensionId/")
    } | ConvertTo-Json -Depth 4
    Set-Content -Path $ChromeManifestPath -Value $ChromeManifest -Encoding UTF8

    $ChromiumRegPaths = @(
        "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$HostName",
        "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$HostName",
        "HKCU:\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\$HostName"
    )
    foreach ($RegPath in $ChromiumRegPaths) {
        New-Item -Path $RegPath -Force | Out-Null
        Set-ItemProperty -Path $RegPath -Name "(Default)" -Value $ChromeManifestPath
    }
    Write-Host "Registered Photon native host for Firefox, Chrome, Edge, and Brave."
} else {
    Write-Host "Registered Photon native host for Firefox. Pass -ChromeExtensionId <id> to register Chromium browsers."
}
