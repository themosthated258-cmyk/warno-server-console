@echo off
cd /d "%~dp0"
set "PY=C:\Users\huwei\AppData\Local\Programs\Python\Python314\python.exe"
if not exist "%PY%" set "PY=python"
echo Starting WARNO Controller 2.0 (source version)...
echo Keep this window open. Log: data\run log file
"%PY%" run_app.py
if errorlevel 1 (
  echo.
  echo Program exited with an error. Please screenshot this window.
  pause
)
