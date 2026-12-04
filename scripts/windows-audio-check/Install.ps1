$ErrorActionPreference = 'Stop'

try {
    if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        throw 'LOCALAPPDATA is not set.'
    }
    $destination = Join-Path $env:LOCALAPPDATA 'ARC-Audio-Check-Experimental'
    if (Test-Path -LiteralPath $destination) {
        throw "The destination already exists: $destination. It was not changed."
    }
    $payload = Join-Path $PSScriptRoot 'payload'
    if (-not (Test-Path -LiteralPath (Join-Path $payload 'arc-audio-check.exe') -PathType Leaf)) {
        throw 'The diagnostic payload is missing.'
    }
    New-Item -ItemType Directory -Path $destination -ErrorAction Stop | Out-Null
    Copy-Item -Path (Join-Path $payload '*') -Destination $destination -Recurse -ErrorAction Stop
    Write-Host "Installed the experimental audio diagnostic to: $destination"
    Write-Host 'Open that folder and read README.txt before testing.'
} catch {
    Write-Error "Installation failed: $($_.Exception.Message)"
    exit 1
}
