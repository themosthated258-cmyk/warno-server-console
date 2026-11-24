@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
set "WARNO_RELEASE_PARENT=%~dp0..\..\正式程序与分发"
set "WARNO_RELEASE_DIR=%WARNO_RELEASE_PARENT%\WARNO控制器2.0"
rem Use the interpreter the project is developed with. Plain "python" may be another one without PySide6.
set "PY=python"
if exist "%LOCALAPPDATA%\Programs\Python\Python314\python.exe" set "PY=%LOCALAPPDATA%\Programs\Python\Python314\python.exe"
"%PY%" -c "import PySide6" >nul 2>nul
if errorlevel 1 (
  echo ERROR: the selected Python has no PySide6: %PY%
  exit /b 1
)
taskkill /IM "WARNO控制器2.0.exe" /F >nul 2>nul
"%PY%" -m PyInstaller --noconfirm "WARNO控制器2.0桌面.spec"
if errorlevel 1 exit /b 1
"%PY%" -c "import json,os,pathlib,shutil; p=pathlib.Path(os.environ['WARNO_RELEASE_DIR']); shutil.move(str(p/'_internal'/'data'),str(p/'data')); (p/'config.template.json').write_text(json.dumps({'groups':[]},ensure_ascii=False,indent=2),encoding='utf-8')"
if errorlevel 1 exit /b 1
"%PY%" finish_release.py "%WARNO_RELEASE_DIR%"
if errorlevel 1 exit /b 1
echo DONE: %WARNO_RELEASE_DIR%\WARNO控制器2.0.exe
