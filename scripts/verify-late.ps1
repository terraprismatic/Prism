# Check delayed remote inputs, two matching resimulations and live handoff.
param([Parameter(Mandatory)][string]$Log, [switch]$RequireNoCancellations, [switch]$Stream, [switch]$RequireFire)
$ErrorActionPreference = 'Stop'
$events = @(Get-Content -LiteralPath $Log | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
    Where-Object { $_.event -notin 'replay_search','replay_skipped','late_owners' })
if ($events[0].event -ne 'offline_lab_loaded') { throw 'Missing lab session' }
if ($events[-1].event -ne 'replay_end' -or $events[-1].result.PSObject.Properties.Name -notcontains 'Ok') {
    throw "No successful completion. $($events[-1].result.Err)"
}
function Assert-LatePair($Values) {
    if ($Values.Count -ne 2) { throw 'Missing pair' }
    foreach ($n in $Values) {
        if ($n -isnot [int] -and $n -isnot [long]) { throw 'Invalid number in pair' }
    }
}
function Assert-LateCount($Value) {
    if (($Value -isnot [int] -and $Value -isnot [long]) -or $Value -lt 0) {
        throw 'Expected a non-negative count'
    }
}
$goal = if ($Stream) {36} else {12}
$spacing = if ($Stream) {3} else {10}
$i = 1
$last = 420 - $spacing
$rows = foreach ($index in 1..$goal) {
    $depth = 4 + (($index - 1) % 4)
    $remote = if ($index % 2) { 65 } else { 129 }
    $cancelled = 0
    do {
        $queue = $events[$i++]
        $arrival = $events[$i++]
        if ($queue.event -ne 'late_queued' -or $queue.depth -ne $depth -or
            $queue.remote -ne $remote -or $queue.from -lt ($last + $spacing) -or $arrival.from -ne $queue.from) {
            throw "Missing scheduled prediction $index"
        }
        if ($arrival.event -eq 'late_cancel') {
            if ($RequireNoCancellations) { throw "Cancelled prediction from $($queue.from)" }
            $cancelled++
        }
    } while ($arrival.event -eq 'late_cancel')
    $commit = $events[$i++]
    $next = $events[$i++]
    $resume = $events[$i++]
    $frame = $queue.from + $depth
    if ($arrival.event -ne 'late_arrived' -or $arrival.frame -ne $frame -or $arrival.draws -lt 1 -or
        $arrival.predicted.Count -ne $depth) { throw "Missing displayed prediction at frame $frame" }
    foreach ($pair in $arrival.predicted) {
        Assert-LatePair $pair
        if ($RequireFire -and !($pair[0] -band 1)) { throw "P1 fire missing at frame $frame" }
        if ($pair[1] -ne 0) { throw 'Expected neutral P2 until delivery' }
    }
    Assert-LatePair $arrival.x
    Assert-LatePair $commit.x
    Assert-LatePair $commit.inputs
    $mobile = $true
    $combatChanges = 0
    foreach ($event in $arrival,$commit) {
        if ($event.combat.Count -ne $depth + 1) { throw "Incomplete combat history at frame $frame" }
        foreach ($tick in $event.combat) {
            Assert-LatePair $tick.state
            Assert-LatePair $tick.lives
            if ($tick.state[1] -ne 1) { $mobile = $false }
        }
    }
    for ($j = 0; $j -le $depth; $j++) {
        $a = $arrival.combat[$j]
        $b = $commit.combat[$j]
        if (($a.state -join ',') -ne ($b.state -join ',') -or ($a.lives -join ',') -ne ($b.lives -join ',')) {
            if (!$j) { throw 'Mismatched starting combat state' }
            $combatChanges++
        }
    }
    $dx = $commit.x[1] - $arrival.x[1]
    if ($commit.event -ne 'late_committed' -or $commit.frame -ne $frame -or $commit.depth -ne $depth -or
        $commit.inputs[0] -ne $arrival.predicted[-1][0] -or $commit.inputs[1] -ne $remote -or
        $commit.x[0] -ne $arrival.x[0] -or ($mobile -and $remote -eq 65 -and $dx -ge 0) -or ($mobile -and $remote -eq 129 -and $dx -le 0) -or
        $commit.matched_bytes -lt 1 -or $commit.restore_us -lt 1 -or $commit.update_us -lt 1 -or
        $null -eq $commit.spawns -or $commit.spawns -lt 0) { throw "Invalid correction at frame $frame" }
    if ($commit.restored_bytes -lt 1 -or $commit.restored_bytes -gt $commit.matched_bytes -or
        $commit.capture_through_replay_us -lt ($commit.restore_us + $commit.update_us)) {
        throw "Missing restore or first pass timing at frame $frame"
    }
    $created = 0
    $discarded = 0
    $changed = 0
    $enemyChanges = 0
    foreach ($name in 'spawns','removals','effect_births','effect_releases','world_births','world_releases',
        'ecl_births','ecl_releases','discarded') { Assert-LateCount $commit.$name }
    foreach ($name in 'predicted_allocations','corrected_allocations','rng_changes') {
        if ($commit.$name.Count -ne $depth) { throw "Missing $name at frame $frame" }
        foreach ($count in $commit.$name) { Assert-LateCount $count }
    }
    foreach ($name in 'predicted_enemies','corrected_enemies') {
        if ($commit.$name.Count -ne $depth + 1) { throw "Missing $name at frame $frame" }
        foreach ($pair in $commit.$name) {
            Assert-LatePair $pair
            foreach ($count in $pair) { Assert-LateCount $count }
        }
    }
    for ($tick = 0; $tick -le $depth; $tick++) {
        if (($commit.predicted_enemies[$tick] -join ',') -ne ($commit.corrected_enemies[$tick] -join ',')) {
            if (!$tick) { throw 'Mismatched starting enemies' }
            $enemyChanges++
        }
        if ($tick -eq $depth) { break }
        $created += $commit.corrected_allocations[$tick]
        $discarded += $commit.predicted_allocations[$tick]
        if ($commit.corrected_allocations[$tick] -ne $commit.predicted_allocations[$tick]) { $changed++ }
    }
    $first = $commit.corrected_enemies[0]
    $end = $commit.corrected_enemies[-1]
    if ($created -ne ($commit.spawns + $commit.world_births + 2 * $commit.ecl_births + $commit.effect_births) -or
        $commit.discarded -gt $discarded -or
        ($first[0] + $first[1] + $commit.spawns - $commit.removals) -ne ($end[0] + $end[1])) {
        throw "Inconsistent object counts at frame $frame"
    }
    Assert-LatePair $next.inputs
    Assert-LatePair $next.x
    if ($next.event -ne 'late_continued' -or $next.frame -ne ($frame + 1) -or $next.previous -ne $remote -or
        $next.inputs[1] -ne 0 -or $resume.event -ne 'live_resumed' -or $resume.index -ne $index -or
        $resume.corrected_frame -ne $frame -or $resume.frame -ne ($frame + 3) -or $resume.draws -lt 1) {
        throw "Live handoff missing at frame $frame"
    }
    $last = $frame
    [pscustomobject]@{ Frame=$frame; Depth=$depth; P2Pixels=($dx / 128); Spawns=$commit.spawns
        Removed=$commit.removals; NewObjects=$created; DifferentBirthTicks=$changed; DifferentEnemyTicks=$enemyChanges
        PredictedDraws=$arrival.draws; LiveDraws=$resume.draws; Cancelled=$cancelled
        Mobile=$mobile; DifferentCombatTicks=$combatChanges
        RestoreBytes=$commit.restored_bytes; ThroughReplayUs=$commit.capture_through_replay_us
        CorrectionUs=($commit.restore_us + $commit.update_us) }
}
if (!($rows | Where-Object Mobile)) { throw 'No verified mobile correction' }
if ($i -ne $events.Count - 1) { throw 'Unexpected events after corrections' }
$rows
