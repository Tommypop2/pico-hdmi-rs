<#
.SYNOPSIS
    Refresh vendor/pico_hdmi from upstream at a given commit.

.EXAMPLE
    .\update-vendor.ps1 -Commit f143f8453c440670cb6b18a9d857d94abf71d734
    .\update-vendor.ps1            # HEAD of the default branch
#>
[CmdletBinding()]
param(
    [string]$Commit = 'HEAD',
    [string]$Repo = 'fliperama86/pico_hdmi'
)

$ErrorActionPreference = 'Stop'

$files = @(
    'include/pico_hdmi/video_output.h'
    'include/pico_hdmi/video_output_rt.h'
    'include/pico_hdmi/video_output_precomposed.h'
    'include/pico_hdmi/hstx_packet.h'
    'include/pico_hdmi/hstx_data_island_queue.h'
    'include/pico_hdmi/hstx_pins.h'
    'src/video_output.c'
    'src/video_output_rt.c'
    'src/hstx_packet.c'
    'src/hstx_data_island_queue.c'
    'src/hstx_pins.c'
    'src/hstx_pins_internal.h'
    'LICENSE'
    'CMakeLists.txt'
)

$root = Join-Path $PSScriptRoot 'vendor\pico_hdmi'

# Resolve a symbolic ref to a concrete sha so the pin is reproducible.
if ($Commit -eq 'HEAD') {
    $Commit = (Invoke-RestMethod "https://api.github.com/repos/$Repo/commits?per_page=1")[0].sha
}
$meta = Invoke-RestMethod "https://api.github.com/repos/$Repo/commits/$Commit"

foreach ($f in $files) {
    $dest = Join-Path $root ($f -replace '/', '\')
    New-Item -ItemType Directory -Force -Path (Split-Path $dest) | Out-Null
    Invoke-WebRequest -Uri "https://raw.githubusercontent.com/$Repo/$Commit/$f" -OutFile $dest
    Write-Host "  $f"
}

Write-Host ""
Write-Host "Vendored $Repo @ $($Commit.Substring(0,7)) - $($meta.commit.message.Split("`n")[0])"
Write-Host "Update vendor/UPSTREAM.md with the new pin, then rebuild:"
Write-Host "  cargo build --release --example feather_bouncing_box --features examples"
