#Requires -Version 5.1
<#
.SYNOPSIS
  Unregisters Photon's native messaging host registry keys and manifests on Windows.
#>
$ErrorActionPreference = "SilentlyContinue"
$HostName = "io.github.imalharr.photon"

$RegPaths = @(
    "HKCU:\Software\Mozilla\NativeMessagingHosts\$HostName",
    "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$HostName",
    "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$HostName",
    "HKCU:\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\$HostName"
)
foreach ($RegPath in $RegPaths) {
    if (Test-Path $RegPath) {
        Remove-Item -Path $RegPath -Recurse -Force
    }
}

$ManifestDir = Join-Path $env:LOCALAPPDATA "Photon\NativeMessagingHosts"
if (Test-Path $ManifestDir) {
    Remove-Item -Path (Join-Path $ManifestDir "$HostName.*.json") -Force
}

Write-Host "Unregistered Photon native messaging host."
