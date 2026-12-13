@echo off
setlocal
cd /d "%~dp0"
set "PY=C:\Users\huwei\AppData\Local\Programs\Python\Python314\python.exe"
if not exist "%PY%" set "PY=python"
"%PY%" tools\sync_game_data.py %*
if errorlevel 1 (
  echo.
  echo [ERROR] sync_game_data failed.
  pause
  exit /b 1
)
echo.
echo [OK] sync_game_data finished.
pause
