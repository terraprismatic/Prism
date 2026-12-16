# Navigate a foreground Steam 1.10c offline lab. Read-only unless -Navigate is set.
param([switch]$Navigate)
$ErrorActionPreference = 'Stop'
$games = @(Get-Process -Name th19)
if ($games.Count -ne 1) { throw 'Open exactly one game for the offline lab' }
$game = $games[0]
$folder = Split-Path -Parent $game.Path
$log = Get-Item -LiteralPath (Join-Path $folder 'modules\prism-lab.jsonl')
$session = Get-Content -LiteralPath $log.FullName -TotalCount 1 | ConvertFrom-Json
if ($session.event -ne 'offline_lab_loaded' -or $session.pid -ne $game.Id -or $log.LastWriteTime -lt $game.StartTime) {
    throw 'Expected a fresh offline lab log for this process'
}
if ((Get-FileHash -LiteralPath $game.Path).Hash -ne 'fe8b1584420d3c2cca08d66f3ab54d0b7a0b383f18a2eae5b3c9607f67405b72') {
    throw 'Unsupported executable'
}
if (-not ('PrismLabMenu' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class PrismLabMenu {
    [DllImport("kernel32.dll")] static extern bool ReadProcessMemory(IntPtr process, IntPtr ptr, out uint value, UIntPtr len, out UIntPtr read);
    public static uint Word(IntPtr process, long address) {
        uint value;
        UIntPtr read;
        if (!ReadProcessMemory(process, new IntPtr(address), out value, (UIntPtr)4, out read) || read.ToUInt64() != 4)
            throw new InvalidOperationException("Game state unavailable");
        return value;
    }
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint MapVirtualKeyW(uint key, uint type);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
}
'@
}
$base = $game.MainModule.BaseAddress.ToInt64()
function Read-LabWord([long]$Address) {
    [PrismLabMenu]::Word($game.Handle, $Address)
}
function Get-LabMenu {
    if ((Read-LabWord ($base + 0x1d1a54)) -ne 0) { return 'Round' }
    $node = Read-LabWord ((Read-LabWord ($base + 0x1d1a24)) + 0x18)
    for ($i = 0; $node -and $i -lt 96; $i++) {
        $task = Read-LabWord $node
        if ($task -and (Read-LabWord $task) -eq 11) {
            $menu = Read-LabWord ($task + 0x24)
            $screen = Read-LabWord ($menu + 0x18)
            $cursor = Read-LabWord ($menu + 0x2c)
            $count = Read-LabWord ($menu + 0x34)
            $mode = Read-LabWord ($base + 0x22b254)
            $matchType = Read-LabWord ($base + 0x22b258)
            if ($screen -eq 11) {
                $p1 = Read-LabWord ($menu + 0x24)
                $p2 = Read-LabWord ($menu + 0x28)
                return "$screen $cursor $count $mode $matchType $p1 $p2"
            }
            return "$screen $cursor $count $mode $matchType"
        }
        $node = Read-LabWord ($node + 4)
    }
    return 'Transition'
}
function Send-LabKey([byte]$Key) {
    $scan = [byte][PrismLabMenu]::MapVirtualKeyW($Key, 0)
    $flags = if ($Key -eq 40) { 1 } else { 0 }
    if ($game.HasExited -or $game.MainWindowHandle -eq [IntPtr]::Zero -or
        [PrismLabMenu]::GetForegroundWindow() -ne $game.MainWindowHandle) {
        throw 'The offline game must be the foreground window'
    }
    [PrismLabMenu]::keybd_event($Key, $scan, $flags, [UIntPtr]::Zero)
    try { Start-Sleep -Milliseconds 125 }
    finally { [PrismLabMenu]::keybd_event($Key, $scan, ($flags -bor 2), [UIntPtr]::Zero) }
    Start-Sleep -Milliseconds 550
}
# Screen, cursor, option count, mode and match type. The last two fields
# only describe the new match once Human vs Human has been confirmed.
$previous = ''
$retries = 0
for ($step = 0; $step -lt 20; $step++) {
    $state = Get-LabMenu
    Write-Output $state
    if (!$Navigate -or $state -eq 'Round') { break }
    if ($state -eq 'Transition') { Start-Sleep -Milliseconds 500; continue }
    if ($state -eq '11 0 19 2 0 1 1') { Start-Sleep -Milliseconds 400; continue }
    if ($state -eq $previous) {
        if ($retries -ge 2) { break }
        $retries++
        Start-Sleep -Milliseconds 450
    } else { $retries = 0 }
    $previous = $state
    $key = switch -Regex ($state) {
        '^1 0 8 '        { 40 }
        '^1 1 8 '        { 90 }
        '^9 0 5 '        { 90 }
        '^8 [0-2] 4 2 0$' { 40 }
        '^8 3 4 2 0$'    { 90 }
        # The final fields are confirmations for P1 (Z) and P2 (Down).
        '^11 0 19 2 0 0 [01]$' { 90 }
        '^11 0 19 2 0 1 0$' { 40 }
    }
    if (!$key -or (Get-LabMenu) -ne $state) { break }
    Send-LabKey $key
}
