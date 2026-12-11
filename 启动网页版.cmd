@echo off
cd /d "%~dp0"
set "PY=C:\Users\huwei\AppData\Local\Programs\Python\Python314\python.exe"
if not exist "%PY%" set "PY=python"
echo Starting WARNO Controller web dashboard (read-only)...
echo A browser tab will open. Keep this window open. Press Ctrl+C to stop.
"%PY%" web\warno_web.py --open
if errorlevel 1 (
  echo.
  echo Program exited with an error. Please screenshot this window.
  pause
)
