# Resume a foreground-guarded menu and firing sequence after a focus change.
param([switch]$Fire)
$ErrorActionPreference = 'Stop'
$process = Get-Process th19
$null = & "$PSScriptRoot\lab-menu.ps1"
$shell = New-Object -ComObject WScript.Shell
$null = $shell.AppActivate([int]$process.Id)
Start-Sleep -Milliseconds 650
& "$PSScriptRoot\lab-menu.ps1" -Navigate
# The title screen is readable several seconds before it
# accepts input on a cold start. Retry only that exact screen.
if ((& "$PSScriptRoot\lab-menu.ps1") -like '1 0 8 *') {
    Start-Sleep -Seconds 2
    & "$PSScriptRoot\lab-menu.ps1" -Navigate
}
if ($Fire) {
    # The character confirmations can lead to a brief loading
    # screen. Wait for a round without sending further menu keys.
    for ($attempt=0; $attempt -lt 20; $attempt++) {
        $state = & "$PSScriptRoot\lab-menu.ps1"
        if ($state -eq 'Round') { break }
        Start-Sleep -Milliseconds 250
    }
    if ($state -ne 'Round') { throw 'Waiting for manual round start' }
    $scan = [byte][PrismLabMenu]::MapVirtualKeyW(90, 0)
    if (!$process.HasExited -and $process.MainWindowHandle -ne [IntPtr]::Zero -and
        [PrismLabMenu]::GetForegroundWindow() -eq $process.MainWindowHandle) {
        [PrismLabMenu]::keybd_event(90,$scan,0,[UIntPtr]::Zero)
        try {
            for ($i=0; $i -lt 450; $i++) {
                if ($process.WaitForExit(100) -or [PrismLabMenu]::GetForegroundWindow() -ne $process.MainWindowHandle) { break }
            }
        } finally { [PrismLabMenu]::keybd_event(90,$scan,2,[UIntPtr]::Zero) }
    }
}
