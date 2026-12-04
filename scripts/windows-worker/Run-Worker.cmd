@echo off
setlocal
if not defined DATABASE_URL goto missing_configuration
if not defined ARC_WORKER_ID goto missing_configuration
if not defined ARC_WORKER_CONTROL_ENDPOINT goto missing_configuration
if not defined ARC_WORKER_CONTROL_TOKEN_FILE goto missing_configuration
if not exist "%~dp0empty-system-plugins\" (
    echo Worker failed: the private empty plugin directory is missing.
    exit /b 1
)
if not exist "%~dp0scanner\gst-plugin-scanner.exe" (
    echo Worker failed: the private plugin scanner is missing.
    exit /b 1
)
set "PATH=%~dp0;%SystemRoot%\System32;%SystemRoot%"
set "GST_PLUGIN_SYSTEM_PATH_1_0=%~dp0empty-system-plugins"
set "GST_PLUGIN_SYSTEM_PATH=%GST_PLUGIN_SYSTEM_PATH_1_0%"
set "GST_PLUGIN_PATH_1_0=%~dp0plugins"
set "GST_PLUGIN_PATH=%GST_PLUGIN_PATH_1_0%"
set "GST_PLUGIN_SCANNER_1_0=%~dp0scanner\gst-plugin-scanner.exe"
set "GST_PLUGIN_SCANNER=%GST_PLUGIN_SCANNER_1_0%"
set "GST_REGISTRY_1_0=%~dp0registry.bin"
set "GST_REGISTRY=%GST_REGISTRY_1_0%"
set "GIO_MODULE_DIR=%~dp0empty-system-plugins"
set "GIO_EXTRA_MODULES=%GIO_MODULE_DIR%"
set "GST_PLUGIN_FEATURE_RANK="
set "GST_DEBUG_FILE="
set "ARC_WORKER_ENABLE_ALSA=false"
set "ARC_WORKER_ENABLE_OUTPUT_FENCING=true"
pushd "%~dp0"
if errorlevel 1 (
    echo Worker failed: could not enter the package directory.
    exit /b 1
)
"%~dp0arc-worker.exe"
set "result=%ERRORLEVEL%"
popd
exit /b %result%

:missing_configuration
echo Worker configuration is incomplete. Read README.txt.
echo Configure DATABASE_URL, ARC_WORKER_ID, ARC_WORKER_CONTROL_ENDPOINT
echo and ARC_WORKER_CONTROL_TOKEN_FILE in the launching shell.
exit /b 1
