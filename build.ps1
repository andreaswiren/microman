<#
.SYNOPSIS
  Builds dist\CompactLXQt.exe. Needs only Docker Desktop (Linux containers).
.PARAMETER SkipImage
  Reuse build\base.qcow2 and rebuild just the launcher.
.PARAMETER Version
  Version number shown in the manager.
#>
param([switch]$SkipImage, [string]$Version = '1.0.0')
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = $PSScriptRoot -replace '\\', '/'
New-Item -ItemType Directory -Force "$root/build", "$root/dist" | Out-Null

# QEMU with GPU support: the WINQ-EMU build published by Try Omarchy, pinned.
$runtime = "$root/build/winq-emu-alpha10-portable.zip"
$runtimeUrl = 'https://github.com/omacom/try-omarchy-windows/releases/download/v1.0.0/winq-emu-alpha10-portable.zip'
$runtimeHash = 'c8207fc496b50cfeebd8eaa242d09672fe4e0436f7a5af9f619443eb1d5710cc'
if (-not (Test-Path $runtime)) { Invoke-WebRequest $runtimeUrl -OutFile $runtime }
if ((Get-FileHash $runtime -Algorithm SHA256).Hash -ne $runtimeHash) { throw "$runtime does not match its pinned SHA-256" }

Write-Host '== launcher'
docker run --rm -e "VERSION=$Version" -v "${root}/launcher:/src" -v "${root}/build:/out" `
  -v compact-lxqt-go:/go -v compact-lxqt-gocache:/root/.cache/go-build golang:1-trixie sh /src/build.sh
Push-Location "$root/launcher"
try { & "$root/build/launcher-tests.exe" } finally { Pop-Location }

if (-not $SkipImage) {
  Write-Host '== system image (10-20 minutes)'
  docker build -q -t compact-lxqt-imagebuilder "$root/image"
  # Privileged: the image is assembled on a loop device.
  docker run --rm --privileged -v /dev:/dev -v "${root}:/src:ro" -v "${root}/build:/out" `
    -v compact-lxqt-work:/work compact-lxqt-imagebuilder bash /src/image/build-image.sh
}
Write-Host '== single exe'
& "$root/build/pack.exe" "$root/build/launcher.exe" "$root/build/base.qcow2" $runtime $Version "$root/dist/CompactLXQt.exe"
