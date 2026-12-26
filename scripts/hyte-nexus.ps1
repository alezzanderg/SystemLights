# Turns HYTE Nexus off (so SystemLights can drive the iBUYPOWER keyboard) or back on.
# Needs administrator rights (HYTE Nexus runs elevated).
#   hyte-nexus.ps1 -Disable   close HYTE Nexus, stop it starting with Windows, set the keyboard purple
#   hyte-nexus.ps1 -Enable    let HYTE Nexus start with Windows again and start it now
param([switch]$Disable, [switch]$Enable)

$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host "Run this as administrator." -ForegroundColor Red
    exit 1
}

if ($Disable) {
    Disable-ScheduledTask -TaskName 'HYTE Nexus' | Out-Null
    Get-Process -Name 'HYTE Nexus', 'HYTE.Nexus.Service' -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep -Seconds 2
    $left = Get-Process -Name 'HYTE Nexus', 'HYTE.Nexus.Service' -ErrorAction SilentlyContinue
    if ($left) { Write-Host "HYTE Nexus is still running." -ForegroundColor Yellow } else { Write-Host "HYTE Nexus closed and disabled at startup." -ForegroundColor Green }
}
elseif ($Enable) {
    Enable-ScheduledTask -TaskName 'HYTE Nexus' | Out-Null
    Start-ScheduledTask -TaskName 'HYTE Nexus'
    Write-Host "HYTE Nexus re-enabled and started." -ForegroundColor Green
}
else {
    Write-Host "Use -Disable or -Enable."
}

Write-Host "Press Enter to close."
[void][Console]::ReadLine()
