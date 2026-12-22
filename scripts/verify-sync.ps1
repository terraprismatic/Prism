# Verify each input transcript first. Then compare only checkpoints for
# input prefixes that are final in both games.
param(
    [Parameter(Mandatory)][string]$HostLog,
    [Parameter(Mandatory)][string]$GuestLog,
    [string]$ReferenceLog,
    [switch]$RequirePair,
    [switch]$SinglePass,
    [Collections.Generic.List[string]]$InputSink
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
function Read-PrismRun([string]$Log, [string]$Mode, [bool]$IncludeClock=$false) {
    $summary = & "$PSScriptRoot\verify-network.ps1" -Log $Log -Mode $Mode -SinglePass:($SinglePass -and $Mode -ne 'reference')
    $rows = @(Get-Content -LiteralPath $Log | ForEach-Object { ConvertFrom-Json -InputObject $_ })
    $start = $rows | Where-Object event -eq network_start
    if ($summary.States -lt ($start.ticks+$start.delay) -or $start.seed.Count -ne 4 -or
        ($Mode -ne 'host' -and !$start.seed_override)) { throw "Missing synchronized seed or states for $Mode" }
    $worlds = @($start.initial) + @(foreach ($row in $rows) {
        if ($row.event -in 'network_tick','network_complete') { $row.worlds }
    })
    # Older forward recordings stored the native counter on each poll.
    if ($Mode -eq 'reference' -and $IncludeClock -and $start.initial.PSObject.Properties.Name -notcontains 'native_frame') {
        foreach ($row in $rows) {
            if ($row.event -in 'network_tick','network_complete' -and $row.PSObject.Properties.Name -contains 'native_frame') {
                $index = $row.frame - $start.frame
                $worlds[$index] | Add-Member -NotePropertyName native_frame -NotePropertyValue $row.native_frame
                # Match the sorted JSON keys written by the native lab.
                $names = @($worlds[$index].PSObject.Properties.Name | Sort-Object)
                $worlds[$index] = $worlds[$index] | Select-Object -Property $names
            }
        }
    }
    if ($summary.States + 1 -ne $worlds.Count) { throw "Incomplete $Mode world history" }
    [pscustomobject]@{ Mode=$Mode; Ticks=@($rows | Where-Object event -eq network_tick); Start=$start; Summary=$summary; Worlds=$worlds; Process=$rows[0].pid }
}
function Assert-PrismEqual($Left, $Right, [string]$Context) {
    $a = ConvertTo-Json -InputObject $Left -Compress -Depth 8
    $b = ConvertTo-Json -InputObject $Right -Compress -Depth 8
    if ($a -cne $b) { throw "Desync in $Context ($a vs $b)" }
}
$a = Read-PrismRun $HostLog 'host'
$b = Read-PrismRun $GuestLog 'guest'
$runs = @($a,$b)
if ($a.Summary.Paired -ne $b.Summary.Paired -or ($RequirePair -and !$a.Summary.Paired)) {
    throw 'Expected a connected pair of games'
}
if ($a.Summary.LivePair -ne $b.Summary.LivePair) { throw 'Different input sources' }
if ($a.Summary.LivePair) {
    # Compare every confirmed word against the seat that supplied it,
    # including extra confirmations on the faster peer.
    foreach ($run in $runs) {
        for ($i=1; $i -lt $run.Worlds.Count; $i++) {
            $t = $i - 1 - $run.Start.delay
            foreach ($side in 0,1) {
                $word = if ($t -lt 0) { 0 } else { $runs[$side].Ticks[$t].submitted }
                if ($run.Worlds[$i].inputs[$side] -ne $word) {
                    throw "Incorrect confirmed input from seat $side at update $i"
                }
            }
        }
    }
}
if ($a.Summary.Paired) {
    if ($a.Process -eq $b.Process -or $a.Summary.Pipeline -ne $b.Summary.Pipeline) {
        throw 'Inconsistent paired processes or delivery clocks'
    }
    Assert-PrismEqual $a.Summary.FinalCounts $b.Summary.FinalCounts 'peer confirmation drain'
    # The remote counters in each trace must come from the actual opposite
    # seat, at exactly the negotiated number of ticks behind.
    foreach ($side in 0,1) {
        $sender = $runs[$side]
        $receiver = $runs[1-$side]
        for ($n=0; $n -lt $receiver.Ticks.Count; $n++) {
            $source = $n - $sender.Summary.Pipeline
            foreach ($field in 'confirmed','depths') {
                $expected = if ($source -ge 0) { $sender.Ticks[$source].$field[$side] } else { 0 }
                if ($receiver.Ticks[$n].$field[$side] -ne $expected) { throw "Wrong peer $side $field at tick $n" }
            }
        }
    }
}
if ($ReferenceLog) { $runs += Read-PrismRun $ReferenceLog 'reference' ($a.Start.initial.PSObject.Properties.Name -contains 'native_frame') }
$through = [math]::Min($a.Summary.States,$b.Summary.States)
if ($through -ne $a.Summary.Confirmed -or $through -ne $b.Summary.Confirmed) { throw 'Peers disagree on the confirmed prefix' }
foreach ($run in $runs) {
    foreach ($field in 'seed','rules','frame','ticks','delay','base_rtt_ms') {
        Assert-PrismEqual $a.Start.$field $run.Start.$field "$($run.Mode) setup $field"
    }
}
# If the local input schedules end on different confirmation counts,
# the reference can also check the extra states on the faster seat.
if ($ReferenceLog) {
    foreach ($peer in @($a,$b)) {
        for ($i=$through+1; $i -le $peer.Summary.States; $i++) {
            Assert-PrismEqual $peer.Worlds[$i] $runs[2].Worlds[$i] "$($peer.Mode) reference tail $i"
        }
    }
}
$peak = @{ enemies=0; bullets=0; attacks=0; lasers=0 }
$advances = @(0,0)
$hits = @(0,0)
$lostLives = @(0,0)
$unequal = 0
$active = 0
$attackFrames = 0
$laserFrames = 0
$lasers = $a.Start.initial.PSObject.Properties.Name -contains 'laser_state'
$fields = @('frame','inputs','rng','table','wave','players','combat','enemies','actors','bullets','shots')
if ($a.Start.initial.PSObject.Properties.Name -contains 'native_frame') { $fields += 'native_frame' }
$attacks = $a.Start.initial.PSObject.Properties.Name -contains 'attack_state'
$ecl = $a.Start.initial.PSObject.Properties.Name -contains 'ecl'
if ($ecl) { $fields += 'ecl' }
if ($attacks) { $fields += @('attacks','attack_state') }
if ($lasers) { $fields += @('lasers','laser_state') }
foreach ($run in $runs) {
    if (($run.Start.initial.PSObject.Properties.Name -contains 'ecl') -ne $ecl -or
        ($run.Start.initial.PSObject.Properties.Name -contains 'attack_state') -ne $attacks -or
        ($run.Start.initial.PSObject.Properties.Name -contains 'laser_state') -ne $lasers) {
        throw 'Different native state formats'
    }
}
for ($i=0; $i -le $through; $i++) {
    $state = $a.Worlds[$i]
    $frame = $i + $a.Start.frame
    if ($state.frame -ne $frame -or $state.rng.Count -ne 4 -or $state.players.Count -ne 2 -or
        $state.wave.cursor.Count -ne 2 -or $state.wave.next.Count -ne 2 -or $state.combat.lives.Count -ne 2 -or
        $state.combat.state.Count -ne 2 -or $state.enemies.Count -ne 2 -or $state.bullets.Count -ne 2 -or
        $state.actors.Count -ne 2 -or $state.shots.Count -ne 2) { throw "Incomplete native state at frame $frame" }
    $hashes = @($state.table) + $state.actors + $state.shots
    if ($ecl) { $hashes += $state.ecl }
    if ($attacks) {
        if ($state.attacks.Count -ne 2 -or $state.attack_state.Count -ne 2) { throw "Incomplete attacks at frame $frame" }
        $hashes += $state.attack_state
        if ($state.attacks[0] + $state.attacks[1] -gt 0) { $attackFrames++ }
    }
    if ($lasers) {
        if ($state.lasers.Count -ne 2 -or $state.laser_state.Count -ne 2) { throw "Incomplete lasers at frame $frame" }
        $hashes += $state.laser_state
        if ($state.lasers[0] + $state.lasers[1] -gt 0) { $laserFrames++ }
    }
    foreach ($hash in $hashes) {
        if ($hash -cnotmatch '^[a-f0-9]{64}$') { throw "Invalid world hash at frame $frame" }
    }
    foreach ($name in $fields) {
        if ($peak.ContainsKey($name)) {
            $peak[$name] = [math]::Max([int]$peak[$name], [int]($state.$name[0] + $state.$name[1]))
        }
    }
    $serialized = ConvertTo-Json -InputObject $state -Compress -Depth 8
    foreach ($run in $runs[1..($runs.Count-1)]) {
        $other = $run.Worlds[$i]
        if ($serialized -ceq (ConvertTo-Json -InputObject $other -Compress -Depth 8)) { continue }
        foreach ($field in $fields) {
            Assert-PrismEqual $state.$field $other.$field "$($run.Mode) frame $frame $field"
        }
    }
    if ($state.bullets[0] + $state.bullets[1] -gt 0) { $active++ }
    if ($state.wave.cursor[0] -ne $state.wave.cursor[1]) { $unequal++ }
    foreach ($side in 0,1) {
        if ($i -eq 0) { continue }
        $previous = $a.Worlds[$i-1]
        if ($state.wave.cursor[$side] -ne $previous.wave.cursor[$side]) { $advances[$side]++ }
        if ($state.combat.state[$side] -eq 4 -and $previous.combat.state[$side] -eq 1) { $hits[$side]++ }
        if ($previous.combat.lives[$side] -eq $state.combat.lives[$side]+1) { $lostLives[$side]++ }
    }
}
if ($null -ne $InputSink) {
    if (!$a.Summary.LivePair) { throw 'Expected live input sources' }
    for ($i=0; $i -lt $a.Start.ticks; $i++) {
        $InputSink.Add("[$($a.Ticks[$i].submitted),$($b.Ticks[$i].submitted)]")
    }
}
[pscustomobject]@{
    LivePair = $a.Summary.LivePair
    Delay = $a.Summary.Delay
    HostGuestDepths4to8 = $runs[0..1].Summary.Depths4to8 -join ' and '
    Seed = $a.Summary.RoundSeed
    Processes = $runs.Process -join ','
    FirstFrame = $a.Start.frame
    LastFrame = $a.Start.frame + $through
    Paired = $a.Summary.Paired
    ReusedSlots = $a.Summary.ReusedSlots + $b.Summary.ReusedSlots
    PeakReservedBytes = $runs[0..1].Summary.PeakReservedBytes -join '/'
    HostGuestHz = $runs[0..1].Summary.DiagnosticHz -join '/'
    HostGuestP95Ms = $runs[0..1].Summary.FrameP95Ms -join '/'
    HostGuestOver20Ms = $runs[0..1].Summary.FramesOver20Ms -join '/'
    ConfirmedUpdates = $through
    Corrections = $a.Summary.Corrections + $b.Summary.Corrections
    Hits = $hits -join '/'
    LostLives = $lostLives -join '/'
    WaveChanges = $advances -join '/'
    DifferentCursorFrames = $unequal
    PeakEnemies = $peak.enemies
    PeakBullets = $peak.bullets
    PeakAttacks = $(if ($attacks) { $peak.attacks })
    PeakLasers = $(if ($lasers) { $peak.lasers })
    BulletFrames = $active
    AttackFrames = $(if ($attacks) { $attackFrames })
    LaserFrames = $(if ($lasers) { $laserFrames })
    OnTimeReference = [bool]$ReferenceLog
}
