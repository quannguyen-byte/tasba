@echo off
if not exist "%~dp0cai-vpn.ps1" (
  echo Hay giai nen file zip truoc, roi chay lai file nay.
  pause
  exit /b 1
)
powershell.exe -NoProfile -STA -ExecutionPolicy Bypass -File "%~dp0cai-vpn.ps1" -Remove
