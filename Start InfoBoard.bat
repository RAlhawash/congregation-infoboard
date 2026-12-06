@echo off
setlocal
cd /d "%~dp0"
title InfoBoard

echo ==========================================
echo   Congregation InfoBoard
echo ==========================================
echo.

set "PY_CMD="
where python >nul 2>nul && set "PY_CMD=python"
if not defined PY_CMD (
  where py >nul 2>nul && set "PY_CMD=py -3"
)

if not defined PY_CMD (
  echo Python 3 was not found. Installing Python 3.12 automatically via Windows winget...
  winget install -e --id Python.Python.3.12 --accept-package-agreements --accept-source-agreements
  if errorlevel 1 (
    echo.
    echo Automatic install failed. Please install Python 3 from the Microsoft Store,
    echo then double-click "Start InfoBoard.bat" again.
    pause
    exit /b 1
  )
  echo.
  echo Python installed! Please close this window and double-click "Start InfoBoard.bat" once more.
  pause
  exit /b 0
)

if not exist ".venv\Scripts\python.exe" (
  echo First-time setup (takes 1-2 minutes, only runs once)...
  echo   1/3 Creating local environment...
  %PY_CMD% -m venv .venv
  echo   2/3 Installing PDF display, browser sync, and offline voice listener...
  ".venv\Scripts\python.exe" -m pip install -q --upgrade pip
  ".venv\Scripts\python.exe" -m pip install -q -r requirements.txt
  echo   3/3 Creating Desktop shortcut...
  powershell -NoProfile -Command "$ws = New-Object -ComObject WScript.Shell; $sc = $ws.CreateShortcut([Environment]::GetFolderPath('Desktop') + '\InfoBoard.lnk'); $sc.TargetPath = '%~f0'; $sc.WorkingDirectory = '%~dp0'; $sc.Save()" >nul 2>nul
  echo.
  echo Setup complete! You can now launch InfoBoard anytime from your Desktop.
  echo.
)

echo Starting InfoBoard on http://localhost:8085/ ...
echo Keep this window open while InfoBoard is running.
echo.

start "" cmd /c "timeout /t 2 /nobreak >nul && start http://localhost:8085/"
".venv\Scripts\python.exe" server.py --port 8085
pause
