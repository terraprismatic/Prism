# Reconstruct the displayed and corrected stream. Check both against the
# independent button schedule once confirmations make inputs immutable.
param([Parameter(Mandatory)][string]$Log, [Parameter(Mandatory)][ValidateSet('host','guest','reference')][string]$Mode,
    [switch]$SinglePass)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$events = @(Get-Content -LiteralPath $Log | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
    Where-Object { $_.event -notin 'replay_search','menu_input','task_change' })
if ($events.Count -lt 4 -or $events[-1].event -ne 'replay_end' -or $events[-1].result.PSObject.Properties.Name -notcontains 'Ok') {
    throw 'Incomplete or failed network lab'
}
$seat = [int]($Mode -eq 'guest')
$start = $events[1]
$reference = $Mode -eq 'reference'
$worldCheck = $start.PSObject.Properties.Name -contains 'initial'
if (($reference -and !$worldCheck) -or ($worldCheck -and ($start.reference -isnot [bool] -or
    $start.reference -ne $reference -or $start.initial.frame -ne $start.frame))) {
    throw 'Wrong native comparison mode'
}
$paired = $start.PSObject.Properties.Name -contains 'paired' -and $start.paired
$pipeline = if ($start.PSObject.Properties.Name -contains 'pipeline') { $start.pipeline } else { 0 }
if (($paired -and ($reference -or $pipeline -notin 0,4)) -or (!$paired -and $pipeline)) {
    throw 'Invalid paired mode'
}
$duel = $start.PSObject.Properties.Name -contains 'duel' -and $start.duel -eq $true
$livePair = $start.PSObject.Properties.Name -contains 'live_pair' -and $start.live_pair
$hasTape = $start.PSObject.Properties.Name -contains 'tape' -and $null -ne $start.tape
if ($livePair -and (!$duel -or !$paired -or $hasTape)) { throw 'Invalid live pair' }
if ($duel) {
    if ($start.ticks -lt 300 -or $start.ticks -gt 18000 -or $start.rules.minutes -ne 5 -or
        $start.rules.difficulty -ne 3 -or ($start.rules.lives -join ',') -ne '2,2' -or
        (!$livePair -and !$reference -and !$hasTape) -or
        ($hasTape -and $start.tape.Count -ne $start.ticks)) { throw 'Invalid duel or recording' }
}
$timed = $start.PSObject.Properties.Name -contains 'single_pass'
if (($timed -and ($start.single_pass -isnot [bool] -or $start.single_pass -ne ($SinglePass.IsPresent -or $reference))) -or
    (!$timed -and $SinglePass)) { throw 'Wrong audit mode for this log' }
if ($events[0].event -ne 'offline_lab_loaded' -or $start.event -ne 'network_start' -or
    $start.seat -ne $seat -or $start.base_rtt_ms -ne 166 -or $start.delay -notin (0..9) -or
    ($start.delay -ne 1 -and !$livePair -and !($duel -and $reference -and $hasTape)) -or
    (!$duel -and $start.ticks -notin 300,1200)) {
    throw 'Wrong network lab or latency profile'
}
function Assert-NetworkPair($Words) {
    if ($Words.Count -ne 2) { throw 'Missing pair of inputs or counters' }
    foreach ($n in $Words) {
        if (($n -isnot [int] -and $n -isnot [long]) -or $n -lt 0) { throw 'Invalid pair' }
    }
}
function Get-ReferencePair([int]$Frame) {
    $t = $Frame - $start.delay
    if ($t -lt 0 -or $t -ge $start.ticks) { return '0,0' }
    if ($duel) {
        if ($reference -and !$hasTape) { $pair = $tick.next } else { $pair = $start.tape[$t] }
        Assert-NetworkPair $pair
        if ($pair[0] -gt 255 -or $pair[1] -gt 255) { throw 'Invalid duel input' }
        return $pair -join ','
    }
    $left = @(65,1,129,9)[[int][math]::Floor($t / 14) % 4]
    $right = @(65,129,9,137,73,1,65,129,0,1)[[int][math]::Floor($t / 5) % 10]
    return "$left,$right"
}
$history = @{}
$submissions = @{}
$states = 0
$depths = @(0) * 9
$i = 2
$confirmed = @(0,0)
$previous = -1
$draws = 0
$overlap = 0
$recycled = 0
$reserved = 0
$discarded = 0
$replayed = 0
$changed = 0
$firstPass = @()
$corrections = @()
$intervals = @()
$previousWork = 0
$total = $start.ticks + 18
$native = $start.frame
$heldFrames = 0
$firstTick = if ($events[2].event -eq 'network_corrected') { $events[3] } else { $events[2] }
$hasClock = $firstTick.PSObject.Properties.Name -contains 'native_frame'
$holds = [Collections.Generic.List[object]]::new()
# Speculation can enter a freeze on a different poll. Measure the
# corrected timeline once each state becomes final.
$confirmedClock = $worldCheck -and ($start.initial.PSObject.Properties.Name -contains 'native_frame')
if ($confirmedClock -and $start.initial.native_frame -ne $native) { throw 'Wrong initial native clock' }
function Test-RoundClock($Tick, $Previous) {
    if ($Tick.native_frame -eq $Previous -and $duel) {
        if (!$holds.Count -or $holds[-1].Native -ne $Previous) {
            $holds.Add([pscustomobject]@{Native=$Previous; First=$Tick.frame; Last=$Tick.frame; Updates=0})
        }
        $holds[-1].Updates++
        $holds[-1].Last = $Tick.frame
        return
    }
    if ($Tick.native_frame -ne $Previous+1) { throw "Invalid native clock after $Previous" }
}
for ($n = 0; $n -lt $total; $n++) {
    $frame = $start.frame + $n
    $commit = $null
    if ($events[$i].event -eq 'network_corrected') { $commit = $events[$i++] }
    $tick = $events[$i++]
    if ($tick.event -ne 'network_tick' -or $tick.index -ne $n -or $tick.frame -ne $frame -or
        $tick.draws -lt $draws -or $tick.total_us -le 0) { throw "Broken live timeline at $frame" }
    if ($hasClock -and !$confirmedClock) {
        if ($n -eq 0) {
            if ($tick.native_frame -ne $native) { throw 'Wrong starting round clock' }
        } else {
            Test-RoundClock $tick $native
            if ($tick.native_frame -eq $native) { $heldFrames++ }
        }
        $native = $tick.native_frame
    }
    $draws = $tick.draws
    if ($timed) {
        if (($n -eq 0 -and $tick.interval_us -ne 0) -or $tick.interval_us -lt $previousWork) {
            throw "Invalid frame interval at $frame"
        }
        $previousWork = $tick.total_us
        if ($n -gt 0) { $intervals += $tick.interval_us }
    }
    Assert-NetworkPair $tick.depths
    Assert-NetworkPair $tick.confirmed
    Assert-NetworkPair $tick.next
    Assert-NetworkPair $tick.live
    if ($livePair) {
        if (($tick.submitted -isnot [int] -and $tick.submitted -isnot [long]) -or $tick.submitted -lt 0 -or
            $tick.submitted -gt 255 -or ($n -ge $start.ticks -and $tick.submitted -ne 0)) {
            throw "Invalid local input at $frame"
        }
        $submissions[$n] = $tick.submitted
        $expected = if ($n -lt $start.delay) { 0 } else { $submissions[($n - [int]$start.delay)] }
        if ($tick.next[$seat] -ne $expected) { throw "Wrong local delay at $frame" }
    }
    if ($reference -and (($tick.depths -join ',') -ne '0,0' -or
        $tick.confirmed[0] -ne ($n+1) -or $tick.confirmed[1] -ne ($n+1))) {
        throw "Reference predicted inputs at $frame"
    }
    if ($n -gt 0 -and ($tick.live -join ',') -ne $history[($n-1)]) { throw "Wrong live handoff at $frame" }
    $depth = [int]$tick.depths[$seat]
    $from = $n - $depth
    if ($depth -gt 8 -or $from -lt $confirmed[$seat] -or ($depth -gt 0) -ne ($null -ne $commit)) {
        throw "Invalid rewind at $frame"
    }
    $depths[$depth]++
    if ($depth) {
        if ($commit.frame -ne $frame -or $commit.predicted.Count -ne $depth -or $commit.applied.Count -ne $depth -or
            $commit.combat.Count -ne ($depth + 1) -or
            ($SinglePass -and $commit.matched_bytes -ne 0) -or
            (!$SinglePass -and $commit.matched_bytes -lt 20000000) -or
            ($timed -and ($commit.checkpoint_bytes -lt 20000000 -or
                (!$SinglePass -and $commit.matched_bytes -ne $commit.checkpoint_bytes) -or
                $commit.validated_us -lt $commit.capture_through_replay_us -or $commit.validated_us -gt $tick.total_us)) -or
            $commit.capture_through_replay_us -lt ($commit.restore_us + $commit.update_us) -or
            $commit.capture_through_replay_us -gt $tick.total_us) {
            throw "Incomplete native correction at $frame"
        }
        if ($commit.PSObject.Properties.Name -contains 'recycled') {
            if ($commit.recycled -lt $recycled -or $commit.recycled -gt $discarded -or
                $commit.reserved_bytes -lt 0 -or $commit.reserved_bytes -gt (64 * 0x68e4)) {
                throw "Invalid detached storage at $frame"
            }
            $recycled = $commit.recycled
            $reserved = [math]::Max([int]$reserved,[int]$commit.reserved_bytes)
            $discarded += $commit.discarded
        }
        $corrections += $tick.total_us
        if ($from -lt $previous) { $overlap++ }
        $previous = $n
        $firstPass += $commit.capture_through_replay_us
        $replayed += $depth
        if ($commit.predicted_x[1-$seat] -ne $commit.x[1-$seat]) { $changed++ }
        for ($j = 0; $j -lt $depth; $j++) {
            $before = $commit.predicted[$j]
            $after = $commit.applied[$j]
            Assert-NetworkPair $before
            Assert-NetworkPair $after
            $key = $from + $j
            if (($before -join ',') -ne $history[$key] -or $before[$seat] -ne $after[$seat] -or
                ($j -eq 0 -and $before[1-$seat] -eq $after[1-$seat])) {
                throw "Incorrect prediction replacement at $key"
            }
            $history[$key] = $after -join ','
        }
    }
    $history[$n] = $tick.next -join ','
    foreach ($side in 0,1) {
        if ($tick.confirmed[$side] -lt $confirmed[$side] -or $tick.confirmed[$side] -gt $n+1) {
            throw "Invalid confirmation at $frame"
        }
    }
    for ($k = $confirmed[$seat]; $k -lt $tick.confirmed[$seat]; $k++) {
        if (!$livePair -and $history[$k] -ne (Get-ReferencePair $k)) { throw "Confirmed input mismatch at $k" }
    }
    $confirmed = $tick.confirmed
    if ($worldCheck) {
        foreach ($world in $tick.worlds) {
            if ($world.frame -ne ($start.frame + $states + 1) -or ($world.inputs -join ',') -ne $history[$states]) {
                throw "Wrong confirmed native state after input $states"
            }
            if ($confirmedClock) {
                Test-RoundClock $world $native
                if ($world.native_frame -eq $native) { $heldFrames++ }
                $native = $world.native_frame
            }
            $states++
        }
        if ($states -ne [math]::Min($n, [int]$confirmed[$seat])) { throw "Incomplete world confirmation at $frame" }
    }
}
$finish = $events[$i++]
$end = $events[$i++]
if ($hasClock -and !$confirmedClock) {
    Test-RoundClock $finish $native
    if ($finish.native_frame -eq $native) { $heldFrames++ }
}
if ($paired) {
    if ($pipeline) {
        Assert-NetworkPair $finish.final_counts
        if ($finish.final_counts[$seat] -ne $confirmed[$seat] -or
            $finish.final_counts[1-$seat] -lt $confirmed[1-$seat] -or $finish.final_counts[1-$seat] -gt $total) {
            throw 'Invalid paired confirmation drain'
        }
        $confirmed = $finish.final_counts
    }
    if ($finish.matched -ne $finish.verified) { throw 'Missing paired checksums' }
}
if ($events.Count -ne $i -or $end.event -ne 'replay_end' -or $end.result.PSObject.Properties.Name -notcontains 'Ok' -or
    $finish.event -ne 'network_complete' -or $finish.frame -ne ($start.frame+$total) -or $finish.ticks -ne $total -or
    $finish.verified -ne [math]::Min($confirmed[0],$confirmed[1]) -or $finish.verified -lt ($start.ticks+$start.delay) -or
    ($finish.inputs -join ',') -ne '0,0' -or $history[($total-1)] -ne '0,0' -or
    $finish.draws -lt $draws -or $draws -lt 1 -or (!$reference -and ($finish.stats.dropped -lt 1 -or $finish.stats.reordered -lt 1 -or
    $finish.stats.received -lt $total -or (!$livePair -and ($changed -lt 1 -or $depths[4..7] -contains 0 -or
    ($seat -eq 0 -and !$overlap)))))) { throw 'Incomplete network lab, missing depth or coverage' }
if ($worldCheck) {
    foreach ($world in $finish.worlds) {
        if ((!$reference -and !$livePair) -or $states -ne $total-1 -or $world.frame -ne $finish.frame -or ($world.inputs -join ',') -ne $history[$states]) {
            throw 'Invalid final world'
        }
        if ($confirmedClock) {
            Test-RoundClock $world $native
            if ($world.native_frame -eq $native) { $heldFrames++ }
            $native = $world.native_frame
        }
        $states++
    }
    if ($finish.states -ne $states -or $states -ne $confirmed[$seat]) { throw 'Missing final confirmed state' }
}
$sorted = @($firstPass | Sort-Object)
$work = @($corrections | Sort-Object)
if ($timed) {
    $intervals += $finish.interval_us
    $intervals = @($intervals | Sort-Object)
    $sum = ($intervals | Measure-Object -Sum).Sum
    # Every entry is rounded down to whole microseconds.
    if ($finish.interval_us -lt $previousWork -or $intervals.Count -ne $total -or
        $sum -gt $finish.elapsed_us -or $finish.elapsed_us - $sum -ge $total) {
        throw 'Frame intervals disagree with elapsed time'
    }
}
[pscustomobject]@{
    Seat = $Mode
    Log = $Log
    States = $states
    RoundSeed = $(if ($worldCheck) { $start.seed -join ',' })
    SinglePass = $SinglePass.IsPresent -or $reference
    Paired = $paired
    LivePair = $livePair
    Delay = $start.delay
    Pipeline = $pipeline
    FinalCounts = $confirmed
    Ticks = $total
    HeldRoundFrames = $heldFrames
    FreezeWindows = $holds.ToArray()
    Confirmed = $finish.verified
    Corrections = $firstPass.Count
    Depths4to7 = $depths[4..7] -join '/'
    Depths4to8 = $depths[4..8] -join '/'
    Overlapping = $overlap
    ReusedSlots = $recycled
    PeakReservedBytes = $reserved
    Replayed = $replayed
    RemotePositionChanges = $changed
    Dropped = $finish.stats.dropped
    Reordered = $finish.stats.reordered
    Draws = $finish.draws
    DiagnosticHz = [math]::Round(1000000 * $total / $finish.elapsed_us,2)
    DrawsPerSecond = [math]::Round(1000000 * $finish.draws / $finish.elapsed_us,2)
    CorrectionMedianMs = $(if ($work.Count) { $work[[math]::Floor($work.Count / 2)] / 1000 })
    CorrectionMaxMs = $(if ($work.Count) { $work[-1] / 1000 })
    CorrectionsOverBudget = @($work | Where-Object { $_ * 60 -gt 1000000 }).Count
    FrameP95Ms = $(if ($timed) { $intervals[[math]::Ceiling($total * 0.95) - 1] / 1000 })
    FrameMaxMs = $(if ($timed) { $intervals[-1] / 1000 })
    FramesOver20Ms = $(if ($timed) { @($intervals | Where-Object { $_ -gt 20000 }).Count })
    FirstPassMedianMs = $(if ($sorted.Count) { $sorted[[math]::Floor($sorted.Count / 2)] / 1000 })
    FirstPassMaxMs = $(if ($sorted.Count) { $sorted[-1] / 1000 })
}
