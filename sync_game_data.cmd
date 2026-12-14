@echo off
setlocal
cd /d "%~dp0"
set "PY=C:\Users\huwei\AppData\Local\Programs\Python\Python314\python.exe"
if not exist "%PY%" set "PY=python"

set "NOPAUSE="
for %%A in (%*) do (
  if /I "%%~A"=="--no-pause" set "NOPAUSE=1"
)

"%PY%" tools\sync_game_data.py %*
if errorlevel 1 (
  echo.
  echo [ERROR] sync_game_data failed.
  if not defined NOPAUSE pause
  exit /b 1
)
"%PY%" tools\export_tactical_data.py
if errorlevel 1 (
  echo.
  echo [WARN] export_tactical_data failed ^(non-fatal for controller^).
)
echo.
echo [OK] sync_game_data + tactical export finished.
if not defined NOPAUSE pause
