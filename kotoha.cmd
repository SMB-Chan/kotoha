@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0kotoha.ps1" %*
exit /b %ERRORLEVEL%
