# Installs SystemLights to C:\Program Files\SystemLights and starts it elevated at logon.
# Elevation is needed because the iBUYPOWER KM7 keyboard's lighting interface only opens for admins.
# Run as administrator:
#   install.ps1                 install / update, start it
#   install.ps1 -Color purple   ...and apply a colour
#   install.ps1 -Uninstall      remove the task and the installed files
param([string]$Color = '', [switch]$Uninstall)

$ErrorActionPreference = 'Stop'
$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host 'Run this as administrator.' -ForegroundColor Red
    exit 1
}

$dest = Join-Path $env:ProgramFiles 'SystemLights'
$exe = Join-Path $dest 'systemlights.exe'
$src = Join-Path $PSScriptRoot '..\target\release\systemlights.exe'

# Close any running copy (installed, or the dev build).
Get-Process -Name systemlights, systemlights.old -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Unregister-ScheduledTask -TaskName SystemLights -Confirm:$false -ErrorAction SilentlyContinue
Remove-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name SystemLights -ErrorAction SilentlyContinue

if ($Uninstall) {
    Remove-Item $dest -Recurse -Force -ErrorAction SilentlyContinue
    Write-Host 'SystemLights uninstalled.' -ForegroundColor Green
    exit 0
}

if (-not (Test-Path $src)) { throw "Build first: cargo build --release ($src not found)" }
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item $src $exe -Force

$user = "$env:USERDOMAIN\$env:USERNAME"
$a = New-ScheduledTaskAction -Execute $exe -Argument '--tray'
$t = New-ScheduledTaskTrigger -AtLogOn -User $user
$s = New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
$p = New-ScheduledTaskPrincipal -UserId $user -RunLevel Highest -LogonType Interactive
Register-ScheduledTask -TaskName SystemLights -Action $a -Trigger $t -Settings $s -Principal $p -Force | Out-Null
Start-ScheduledTask -TaskName SystemLights
Start-Sleep -Seconds 3

if ($Color) {
    & $exe color $Color | Out-Null
    Start-Sleep -Milliseconds 500
}
$running = Get-Process -Name systemlights -ErrorAction SilentlyContinue
Write-Host "Installed to $exe" -ForegroundColor Green
Write-Host ("Tray app running: " + [bool]$running)
