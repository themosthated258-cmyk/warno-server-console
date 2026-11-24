@echo off
cd /d "%~dp0"
set "PY=C:\Users\huwei\AppData\Local\Programs\Python\Python314\python.exe"
if not exist "%PY%" set "PY=python"
"%PY%" diag_roster.py
echo.
pause
