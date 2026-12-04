param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('ListDevices', 'Run')]
    [string] $Mode
)

$ErrorActionPreference = 'Stop'

try {
    $root = $PSScriptRoot
    $emptyPlugins = Join-Path $root 'empty-system-plugins'
    if (-not (Test-Path -LiteralPath $emptyPlugins -PathType Container)) {
        throw 'The isolated system-plugin directory is missing.'
    }
    $env:PATH = "$root;$env:SystemRoot\System32;$env:SystemRoot"
    $env:GST_PLUGIN_SYSTEM_PATH_1_0 = $emptyPlugins
    $env:GST_PLUGIN_SYSTEM_PATH = $emptyPlugins
    $env:GST_PLUGIN_PATH_1_0 = Join-Path $root 'plugins'
    $env:GST_PLUGIN_PATH = $env:GST_PLUGIN_PATH_1_0
    $env:GST_PLUGIN_SCANNER_1_0 = Join-Path $root 'scanner\gst-plugin-scanner.exe'
    $env:GST_PLUGIN_SCANNER = $env:GST_PLUGIN_SCANNER_1_0
    $env:GST_REGISTRY_1_0 = Join-Path $root 'registry.bin'
    $env:GST_REGISTRY = $env:GST_REGISTRY_1_0
    Remove-Item Env:\GST_PLUGIN_FEATURE_RANK, Env:\GST_DEBUG_FILE -ErrorAction SilentlyContinue
    Push-Location $root
    try {
        if ($Mode -eq 'ListDevices') {
            & (Join-Path $root 'arc-audio-check.exe') --list-devices
        } else {
            & (Join-Path $root 'arc-audio-check.exe') --run (Join-Path $root 'config.json')
        }
        exit $LASTEXITCODE
    } finally {
        Pop-Location
    }
} catch {
    Write-Error "Audio diagnostic failed: $($_.Exception.Message)"
    exit 1
}
