param([Parameter(Mandatory)][string]$Log)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/wave-checks.ps1"
$events = @(Get-Content -LiteralPath $Log | ForEach-Object { ConvertFrom-Json -InputObject $_ })
$first = $events[1]
$last = $events[-1]
if ($events.Count -lt 4 -or $events[0].event -ne 'offline_lab_loaded' -or
    $first.event -ne 'wave_observed' -or $last.event -ne 'order_end' -or
    $last.ticks -ne 1200 -or $last.frame -ne $first.frame + 1199) { throw 'Incomplete wave session' }
if ($first.wave.cursor[0] -ne $first.wave.cursor[1]) { throw 'Unequal starting positions' }

# Pair by ordinal, since the same wave can occur twice in succession.
$rows = @{}
$ordinal = @(0,0)
$previous = $null
$frame = $first.frame - 1
$fire = @(0,0)
foreach ($entry in $events[1..($events.Count - 1)]) {
    Assert-WaveNumbers $entry.frame 1
    Assert-WaveNumbers $entry.fire_ticks 2
    $elapsed = $entry.frame - $frame
    if ($elapsed -lt 0 -or (!$elapsed -and $entry -ne $last)) { throw 'Invalid observation frame' }
    foreach ($side in 0,1) {
        $delta = $entry.fire_ticks[$side] - $fire[$side]
        if ($delta -lt 0 -or $delta -gt $elapsed) { throw 'Invalid fire duration' }
    }
    if ($entry -eq $last) { break }
    if ($entry.event -ne 'wave_observed') { throw 'Unexpected observation' }
    Assert-WaveRecord $entry.wave
    if ($previous) {
        $advanced = @(Get-WaveAdvances $previous $entry.wave)
        if (!$advanced.Count) { throw 'Duplicate wave observation' }
        foreach ($side in $advanced) {
            $ordinal[$side]++
            $index = $ordinal[$side]
            if (!$rows.ContainsKey($index)) {
                $rows[$index] = [pscustomobject]@{ Step=$index; Wave=$previous.next[$side]; P1Frame=$null; P2Frame=$null; P1LeadFrames=$null }
            }
            $row = $rows[$index]
            if ($row.Wave -ne $previous.next[$side]) { throw "Wave order differs at step $index" }
            if ($side -eq 0) { $row.P1Frame = $entry.frame } else { $row.P2Frame = $entry.frame }
            if ($row.P1Frame -and $row.P2Frame) { $row.P1LeadFrames = $row.P2Frame - $row.P1Frame }
        }
    }
    $previous = $entry.wave
    $fire = $entry.fire_ticks
    $frame = $entry.frame
}
if (0 -in $ordinal) { throw 'No shared wave advance' }
$rows.Values | Sort-Object Step
