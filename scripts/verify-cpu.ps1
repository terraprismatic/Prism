# Validate the passive Steam CPU trace without assuming a cut-in duration.
param([Parameter(Mandatory)][string]$Log)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$start = $null
$finish = $null
$seed = $null
$count = $frame = $held = $windows = $dense = $peakShots = $peakActors = $peakLasers = 0
$holding = $false
$last = $null
foreach ($line in [IO.File]::ReadLines((Get-Item -LiteralPath $Log).FullName)) {
    $row = ConvertFrom-Json -InputObject $line
    if ($finish) { throw 'Unexpected data after CPU end' }
    if ($row.event -eq 'cpu_start') {
        if ($start -or !$seed -or $row.matchup -ne 2 -or ($row.chars -join ',') -ne '6,2' -or
            $row.rules.minutes -ne 5 -or $row.rules.difficulty -ne 3 -or ($row.rules.lives -join ',') -ne '2,2') {
            throw 'Expected seeded Seiran vs Sanae, Lunatic CPU duel'
        }
        $start = $row
        continue
    }
    if (!$start) {
        if ($row.event -eq 'cpu_seed' -and $row.rng.Count -eq 4) { $seed = $row.rng }
        if ($row.event -in 'cpu_tick','cpu_end','cpu_error') { throw 'Missing CPU setup' }
        continue
    }
    if ($row.event -eq 'cpu_end') {
        $finish = $row
        continue
    }
    if ($row.event -ne 'cpu_tick' -or $row.index -ne $count -or $row.frame -lt 1 -or
        $row.frame -lt $frame -or $row.frame -gt $frame+1 -or $row.rng.Count -ne 4 -or
        $row.sides.Count -ne 2 -or $row.lives.Count -ne 2) { throw "Broken CPU timeline at $count" }
    $same = $row.frame -eq $frame
    if ($same) {
        if (!$holding) { $windows++ }
        $held++
    }
    foreach ($i in 0,1) {
        $p = $row.sides[$i]
        if ($p.buttons -lt 0 -or $p.buttons -gt 255 -or $p.game -lt 0 -or $p.game -gt 255 -or
            ($same -and $p.game -ne $last.sides[$i].game) -or (!$same -and $p.buttons -ne $p.game)) {
            throw "Unexpected CPU input clock at update $count side $i"
        }
    }
    $shots = $row.sides[0].bullets + $row.sides[1].bullets
    if ($shots -ge 1000) { $dense++ }
    $peakShots = [math]::Max($peakShots, [int]$shots)
    $peakActors = [math]::Max($peakActors, [int]($row.sides[0].enemies + $row.sides[1].enemies))
    $peakLasers = [math]::Max($peakLasers, [int]($row.sides[0].lasers + $row.sides[1].lasers))
    $holding = $same
    $frame = $row.frame
    $last = $row
    $count++
}
if (!$finish -or !$last -or $finish.updates -ne $count -or $finish.frame -ne $frame -or
    ($finish.lives -join ',') -ne ($last.lives -join ',') -or
    ($frame -lt 18000 -and $last.lives -notcontains 0)) { throw 'Incomplete CPU recording' }
[pscustomobject]@{
    Log=$Log
    Updates=$count
    NativeFrame=$frame
    Lives=$last.lives -join '/'
    Freezes=$windows
    HeldUpdates=$held
    PeakBullets=$peakShots
    PeakEnemies=$peakActors
    PeakLasers=$peakLasers
    ThousandBulletUpdates=$dense
}
