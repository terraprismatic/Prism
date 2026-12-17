# Check one offline lab recording. A partial log must never count as a pass.
param([Parameter(Mandatory)][string]$Log)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/wave-checks.ps1"
$events = @(Get-Content -LiteralPath $Log | ForEach-Object { ConvertFrom-Json -InputObject $_ })
if (!$events.Count -or $events[0].event -ne 'offline_lab_loaded') { throw 'No lab session' }
$failed = $events | Where-Object { $_.event -eq 'replay_end' -and $_.result.Err } | Select-Object -First 1
if ($failed -and $failed.result.Err -ne 'state diverged') { throw "Replay failed. $($failed.result.Err)" }
$i = 1
$windows = 0
$discarded = 0
$results = do {
    while ($i -lt $events.Count -and $events[$i].event -in 'replay_search','replay_skipped','combat_observed') { $i++ }
    $start = $events[$i++]
    $loop = $start.mode -in 'Loop','Waves','Pressure'
    if (!$windows) { $mode = $start.mode }
    if ($mode -ne $start.mode) { throw 'Mixed lab modes' }
    $size = if ($loop) { 4 + ($windows % 4) } else { 8 }
    if ($start.event -ne 'replay_begin' -or $start.frame -ne $start.from + $size -or $start.inputs.Count -ne ($size + 1)) {
        throw "Missing $size-frame source window"
    }
    if ($windows -gt 0 -and (!$loop -or $start.frame -lt ($lastFrame + 10))) {
        throw 'Missing or overlapping live correction'
    }
    $depths = @(8)
    if ($start.mode -in 'Hit','Life','Mixed','Loop','Waves','Pressure','Sequence') {
        if ($start.births.Count -ne $size -or $start.removals.Count -ne $size -or
            ($start.births | Measure-Object -Sum).Sum -ne $start.spawns) { throw 'Missing enemy timeline' }
        foreach ($count in ($start.births + $start.removals)) {
            if ($null -eq $count -or $count -lt 0) { throw 'Invalid enemy event count' }
        }
    }
    switch ($start.mode) {
        'Sequence' {
            if ($start.waves.Count -ne 9) { throw 'Missing source wave history' }
            $advance = $null
            Assert-WaveRecord $start.waves[0]
            foreach ($j in 1..8) {
                $old = $start.waves[$j - 1]
                $new = $start.waves[$j]
                Assert-WaveRecord $new
                $advanced = @(Get-WaveAdvances $old $new)
                if (!$advance -and $j -le 4 -and $advanced.Count -eq 1) {
                    $advance = $start.from + $j
                    $player = $advanced[0] + 1
                    $waveId = $new.selected
                }
            }
            if (!$advance) { throw 'Missing independent wave advance in first four ticks' }
            $depths = @(4,5,6,7,8)
        }
        { $_ -in 'Hit','Life' } {
            if ($start.combat.Count -ne 9) {
                throw 'Missing source combat history'
            }
            foreach ($sample in $start.combat) {
                if ($sample.state.Count -ne 2 -or $sample.lives.Count -ne 2) { throw 'Incomplete combat record' }
            }
            $found = $false
            foreach ($j in 1..4) {
                $old = $start.combat[$j - 1]
                $new = $start.combat[$j]
                foreach ($side in 0,1) {
                    if ($start.mode -eq 'Hit' -and $old.state[$side] -eq 1 -and $new.state[$side] -eq 4) { $found = $true }
                    if ($start.mode -eq 'Life' -and $old.lives[$side] -gt 0 -and $new.lives[$side] -eq $old.lives[$side] - 1) { $found = $true }
                }
            }
            if (!$found) { throw 'No qualifying hit or life loss in first four ticks' }
            $depths = @(4,5,6,7,8)
        }
        { $_ -in 'Loop','Waves','Pressure' } {
            if ($start.mode -in 'Waves','Pressure' -and $start.spawns -lt 1) { throw 'No enemy spawn in wave' }
            if ($start.mode -eq 'Pressure' -and ($start.inputs | Where-Object { $_[1] -ne 0 })) { throw 'Expected idle P2' }
            if ($start.combat.Count -ne ($size + 1)) { throw 'Missing live combat records' }
            $depths = @($size)
        }
        'Mixed' {
            if ($start.spawns -le 0 -or ($start.removals | Measure-Object -Sum).Sum -le 0) {
                throw 'Expected both enemy spawns and removals'
            }
            $depths = @(4,5,6,7,8)
        }
        'Retire' {
            if ($start.spawns -ne 0 -or $start.removals.Count -ne $size -or
                ($start.removals[0..3] | Measure-Object -Sum).Sum -le 0) { throw 'Missing early enemy removal' }
            $depths = @(4,5,6,7,8)
        }
        'Remote' {
            if ($start.spawns -ne 0 -or ($start.inputs[0][0] -band 192) -notin 64,128) { throw 'Missing remote motion' }
            $depths = @(4,5,6,7,8)
        }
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
        if ($start.mode -in 'Remote','Retire','Mixed','Loop','Waves','Pressure','Sequence') {
            $remote = [int]($start.mode -ne 'Remote')
            $local = 1 - $remote
            $held = if ($remote -eq 0) { $start.inputs[0][0] } elseif ($start.mode -eq 'Pressure') { 65 } else { 64 }
            if ($prediction.predicted_words.Count -ne $depth -or
                $prediction.expected_x[$remote] -eq $prediction.predicted_x[$remote] -or
                $prediction.expected_x[$local] -ne $prediction.predicted_x[$local]) {
                throw "Expected only the remote X coordinate to change at depth $depth"
            }
            $removed = 0
            $extraRemoved = 0
            $skippedRemoved = 0
            $trackRemovals = $loop -and ($start.mode -eq 'Pressure' -or
                $null -ne $prediction.extra_removals -or $null -ne $prediction.skipped_removals)
            if ($trackRemovals) {
                Assert-WaveNumbers $prediction.extra_removals $depth 512
                Assert-WaveNumbers $prediction.skipped_removals $depth 512
            }
            $directionChanged = $false
            for ($j=0; $j -lt $depth; $j++) {
                $words = $prediction.predicted_words[$j]
                if ($words.Count -ne 2 -or $words[$remote] -ne $held -or $words[$local] -ne $start.inputs[$j+1][$local]) {
                    throw "Wrong remote prediction or changed local inputs at step $j"
                }
                if ($remote -eq 1) { $removed += $start.removals[$j] }
                if ($trackRemovals) {
                    if ($prediction.skipped_removals[$j] -gt $start.removals[$j]) { throw 'Invalid skipped removal count' }
                    $extraRemoved += $prediction.extra_removals[$j]
                    $skippedRemoved += $prediction.skipped_removals[$j]
                }
                if (($start.inputs[$j+1][$remote] -band 192) -ne ($held -band 192)) { $directionChanged = $true }
            }
            if ($prediction.removed -ne ($removed + $extraRemoved - $skippedRemoved)) { throw "Wrong predicted removal count at depth $depth" }
            if ($start.mode -eq 'Remote' -and !$directionChanged) { throw 'Missing direction change in remote inputs' }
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
            if ($start.mode -in 'Hit','Life','Loop','Waves','Pressure') {
                $source = $start.combat[$step]
                foreach ($name in 'state','lives') {
                    if ($tick.combat.$name.Count -ne 2 -or ($tick.combat.$name -join ',') -ne ($source.$name -join ',')) {
                        throw "Wrong $name at frame $frame"
                    }
                }
            }
            if ($start.mode -eq 'Sequence') {
                $source = $start.waves[$step]
                Assert-WaveRecord $tick.wave
                foreach ($field in 'cursor','next','active','selected') {
                    if ($null -eq $tick.wave.$field -or ($tick.wave.$field -join ',') -ne ($source.$field -join ',')) {
                        throw "Wrong wave $field at frame $frame"
                    }
                }
            }
            if ($start.mode -in 'Hit','Life','Mixed','Loop','Waves','Pressure','Sequence' -and $tick.spawned -ne $start.births[$step-1]) {
                throw "Wrong enemy spawn count at frame $frame"
            }
            if ($start.mode -in 'Hit','Life','Retire','Mixed','Loop','Waves','Pressure','Sequence' -and $tick.removed -ne $start.removals[$step-1]) {
                throw "Wrong enemy removal count at frame $frame"
            }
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
        $row = [ordered]@{ Depth=$depth; From=$start.from; RestoreUs=$corrected.restore_us; UpdateUs=$micros; DrawWords=$draw; Rotations=$wraps }
        if ($start.mode -eq 'Sequence') {
            $row.Wave = $waveId
            $row.Player = $player
            $row.AdvancedAt = $advance
        }
        if ($start.mode -in 'Remote','Retire','Mixed','Loop','Waves','Pressure','Sequence') {
            $row.RemoteCorrectionPx = [Math]::Abs([long]$prediction.predicted_x[$remote] - $corrected.corrected_x[$remote]) / 128
        }
        if ($start.mode -in 'Hit','Life') {
            $field = if ($start.mode -eq 'Hit') { 'state' } else { 'lives' }
            if ($prediction.combat.$field.Count -ne 2) { throw "Missing predicted $field" }
            $row.Predicted = $prediction.combat.$field -join ','
            $row.Corrected = $start.combat[$depth].$field -join ','
        }
        if ($loop) {
            $row.Spawns = $start.spawns
            $row.Removals = ($start.removals | Measure-Object -Sum).Sum
            # Early loop builds did not allow any additional predicted enemies.
            $row.PredictionOnly = [int]$prediction.extra_spawns
            $row.CorrectionOnly = [int]$prediction.skipped_spawns
            if ($start.mode -eq 'Pressure') {
                if ($prediction.independent_spawns -isnot [bool] -or !$prediction.independent_spawns -or
                    $prediction.skipped_spawns -ne 0 -or $null -eq $prediction.extra_spawns) {
                    throw 'Missing independent prediction'
                }
                $row.CorrectionOnly = $start.spawns
            }
            if ($trackRemovals) {
                $row.ExtraRemovals = $extraRemoved
                $row.SkippedRemovals = $skippedRemoved
                $maxRemovals = $start.enemies[0] + $start.enemies[1] + $start.spawns - $row.CorrectionOnly + $row.PredictionOnly
                if ($prediction.removed -gt $maxRemovals) { throw 'Too many predicted removals' }
            }
            if ($row.CorrectionOnly -lt 0 -or $row.CorrectionOnly -gt $start.spawns) { throw 'Invalid skipped spawn count' }
            $discarded += $row.PredictionOnly
            if ($row.PredictionOnly -lt 0 -or $discarded -gt 64) { throw 'Invalid speculative spawn count' }
        }
        [pscustomobject]$row
    }
    $windows++
    if ($loop) {
        while ($events[$i].event -in 'replay_search','replay_skipped') { $i++ }
        $resume = $events[$i++]
        if ($resume.event -ne 'live_resumed' -or $resume.index -ne $windows -or
            $resume.corrected_frame -ne $start.frame -or $resume.frame -ne ($start.frame + 3) -or
            $null -eq $resume.draws -or $resume.draws -lt 1) {
            throw "Missing live update or draw after correction $windows"
        }
        $lastFrame = $start.frame
        $rows[0] | Add-Member -NotePropertyName Draws -NotePropertyValue $resume.draws
    }
    $rows
} while ($loop -and $windows -lt 12)
$end = $events[$i++]
if ($end.event -ne 'replay_end' -or $end.result.PSObject.Properties.Name -notcontains 'Ok' -or $i -ne $events.Count) {
    throw 'Missing final success or multiple sessions in log'
}
$results
