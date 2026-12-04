@echo off
setlocal
if not defined LOCALAPPDATA (
    echo Installation failed: LOCALAPPDATA is not set.
    exit /b 1
)
set "destination=%LOCALAPPDATA%\ARC-Worker-Experimental"
if exist "%destination%" (
    echo Installation failed: the destination already exists. It was not changed.
    echo %destination%
    exit /b 1
)
if not exist "%~dp0payload\arc-worker.exe" (
    echo Installation failed: the worker payload is missing.
    exit /b 1
)
mkdir "%destination%"
if errorlevel 1 (
    echo Installation failed: could not create the destination.
    exit /b 1
)
"%SystemRoot%\System32\robocopy.exe" "%~dp0payload" "%destination%" /E /R:2 /W:1 /NFL /NDL /NJH /NJS
if errorlevel 8 (
    echo Installation failed: payload copy failed. Inspect the partial destination before retrying.
    exit /b 1
)
echo Installed experimental Windows worker to:
echo %destination%
echo Read README.txt before configuring or running it. Installation does not start audio.
exit /b 0
