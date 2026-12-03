@echo off
rem psv-agent launcher: runs the exe from this folder (psv-agent.toml is read from here too)
cd /d "%~dp0"
chcp 65001 >nul
psv-agent.exe %*
echo.
echo psv-agent exited. Press any key to close.
pause >nul
