@echo off
setlocal
cd /d "%~dp0"
set "PY=C:\Users\huwei\AppData\Local\Programs\Python\Python314\python.exe"
if not exist "%PY%" set "PY=python"

set "NOPAUSE="
set "CHECKONLY="
set "GAMEDIR="

:parse_args
if "%~1"=="" goto after_parse
set "ARG=%~1"
if /I "%ARG%"=="--no-pause" set "NOPAUSE=1"
if /I "%ARG%"=="--no-pause" goto next_arg
if /I "%ARG%"=="--check-only" set "CHECKONLY=1"
if /I "%ARG%"=="--check-only" goto next_arg
if /I "%ARG%"=="--game" goto parse_game_value
set "PREFIX=%ARG:~0,7%"
if /I "%PREFIX%"=="--game=" goto parse_game_eq
goto next_arg

:parse_game_value
if "%~2"=="" goto next_arg
set "GAMEDIR=%~2"
shift
goto next_arg

:parse_game_eq
set "GAMEDIR=%ARG:~7%"

:next_arg
shift
goto parse_args

:after_parse

"%PY%" tools\sync_game_data.py %*
if errorlevel 1 (
  echo.
  echo [ERROR] sync_game_data failed.
  if not defined NOPAUSE pause
  exit /b 1
)

if not defined GAMEDIR goto tactical_no_game
if not defined CHECKONLY goto tactical_game_only
"%PY%" tools\export_tactical_data.py --game-dir "%GAMEDIR%" --check-only
goto tactical_done
:tactical_game_only
"%PY%" tools\export_tactical_data.py --game-dir "%GAMEDIR%"
goto tactical_done
:tactical_no_game
if not defined CHECKONLY goto tactical_plain
"%PY%" tools\export_tactical_data.py --check-only
goto tactical_done
:tactical_plain
"%PY%" tools\export_tactical_data.py
:tactical_done

if errorlevel 1 (
  echo.
  echo [WARN] export_tactical_data failed ^(non-fatal for controller^).
)
echo.
echo [OK] sync_game_data + tactical export finished.
if not defined NOPAUSE pause
