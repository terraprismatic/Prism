# Check one offline lab recording. A partial log must never count as a pass.
param([Parameter(Mandatory)][string]$Log)
$ErrorActionPreference = 'Stop'
$events = @(Get-Content -LiteralPath $Log | ForEach-Object { ConvertFrom-Json -InputObject $_ })
if (!$events.Count -or $events[0].event -ne 'offline_lab_loaded') { throw 'No lab session' }
$failed = $events | Where-Object { $_.event -eq 'replay_end' -and $_.result.Err } | Select-Object -First 1
if ($failed -and $failed.result.Err -ne 'state diverged') { throw "Replay failed. $($failed.result.Err)" }
$i = 1
while ($i -lt $events.Count -and $events[$i].event -in 'replay_search','replay_skipped') { $i++ }
$start = $events[$i++]
if ($start.event -ne 'replay_begin' -or $start.frame -ne $start.from + 8 -or $start.inputs.Count -ne 9) {
    throw 'Missing eight-frame source window'
}
$depths = @(8)
switch ($start.mode) {
    'Dual' {
        if ($start.spawns -ne 0 -or 0 -in $start.enemies) { throw 'Unexpected enemy population in dual test' }
        foreach ($pair in $start.inputs) {
            if (($pair -join ',') -ne '0,0') { throw 'Expected neutral original inputs in dual test' }
        }
        $depths = @(4,5,6,7,8)
    }
    'Angles' {
        if ($start.spawns -ne 0) { throw 'Unexpected spawn in rotation test' }
        $depths = @(4,5,6,7,8)
    }
    'Rng' { $depths = @(4,5,6,7,8) }
    'Depths' { $depths = @(4,5,6,7,8) }
    'Projectiles' {
        if (($start.bullets[0] + $start.bullets[1]) -le 0) { throw 'No projectile in source' }
    }
    'Spawn' { if ($start.spawns -le 0) { throw 'No enemy spawn in source' } }
    'Fire' {}
    'Stable' {}
    default { throw 'Unknown lab mode' }
}
$traces = @{}
$rotations = @{}
$rows = foreach ($depth in $depths) {
    $prediction = $events[$i++]
    if ($prediction.event -ne 'prediction' -or $prediction.depth -ne $depth -or
        $prediction.predicted_x.Count -ne 2 -or $prediction.expected_x.Count -ne 2 -or
        ($prediction.predicted_x -join ',') -eq ($prediction.expected_x -join ',')) {
        throw "Missing divergent prediction at depth $depth"
    }
    if ($start.mode -eq 'Dual' -and (($prediction.predicted_inputs -join ',') -ne '129,65' -or
        $prediction.expected_x[0] -eq $prediction.predicted_x[0] -or
        $prediction.expected_x[1] -eq $prediction.predicted_x[1])) {
        throw "Both players must move and fire during the wrong prediction at depth $depth"
    }
    $micros = 0
    $draw = 0
    $wraps = 0
    $fired = $false
    $rngChanged = $false
    for ($step = 1; $step -le $depth; $step++) {
        $tick = $events[$i++]
        $frame = $start.from + $step
        if ($tick.event -ne 'replayed' -or $tick.frame -ne $frame) { throw "Missing tick $frame at depth $depth" }
        $trace = ConvertTo-Json -InputObject $tick.rng_updates -Compress -Depth 5
        if ($traces.ContainsKey($frame) -and $traces[$frame] -ne $trace) {
            throw "RNG updates diverged at frame $frame, depth $depth. Earlier $($traces[$frame]) vs $trace"
        }
        $traces[$frame] = $trace
        if ($start.mode -eq 'Angles' -and $null -eq $tick.rotations) { throw "Missing rotation count at $frame" }
        if ($rotations.ContainsKey($frame) -and $rotations[$frame] -ne $tick.rotations) {
            throw "Rotation count changed at frame $frame, depth $depth"
        }
        $rotations[$frame] = $tick.rotations
        $wraps += $tick.rotations
        if ($tick.rng_updates.Count -gt 0) { $rngChanged = $true }
        if ($null -eq $tick.differences -or $tick.differences.Count -ne 0) {
            throw "State mismatch at frame $frame, depth $depth. Inspect $Log for differing offsets."
        }
        $fired = $fired -or (($start.inputs[$step][0] -bor $start.inputs[$step][1]) -band 1)
        $micros += $tick.us
        $draw += $tick.draw_words
    }
    if ($start.mode -eq 'Angles' -and $wraps -le 0) { throw "No rotations exercised at depth $depth" }
    if ($start.mode -eq 'Rng' -and !$rngChanged) { throw "No RNG change at depth $depth" }
    if ($start.mode -in 'Fire','Depths' -and !$fired) { throw "No fire input at depth $depth" }
    $corrected = $events[$i++]
    if ($corrected.event -ne 'corrected' -or $corrected.ticks -ne $depth -or
        ($corrected.corrected_x -join ',') -ne ($prediction.expected_x -join ',') -or
        $corrected.simulation_us -ne $micros -or $corrected.restored_bytes -le 0) {
        throw "Incomplete correction at depth $depth"
    }
    [pscustomobject]@{ Depth=$depth; From=$start.from; RestoreUs=$corrected.restore_us; UpdateUs=$micros; DrawWords=$draw; Rotations=$wraps }
}
$end = $events[$i++]
if ($end.event -ne 'replay_end' -or $end.result.PSObject.Properties.Name -notcontains 'Ok' -or $i -ne $events.Count) {
    throw 'Missing final success or multiple sessions in log'
}
$rows
