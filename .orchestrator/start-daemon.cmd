@echo off
chcp 65001 >nul
title SnapMatrix Multi-Agent Dispatch Daemon v3 (Agy + Codex + Devin SWE-2.1 Max)
set "SCRIPT_DIR=%~dp0"

where pwsh >nul 2>nul
if %ERRORLEVEL% EQU 0 (
    pwsh -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%dispatch-daemon.ps1" -Mode Auto
) else (
    powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%dispatch-daemon.ps1" -Mode Auto
)
pause
