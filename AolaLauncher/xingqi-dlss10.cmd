@echo off
setlocal
set "AOLA_PERF_DIR=%~dp0perf-local"
set "XINGQI_SESSION_DLSS=1"
"%~dp0xingqi-launcher.exe"
endlocal
