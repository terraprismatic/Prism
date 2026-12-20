# Run a bounded offline test on a clean Steam installation.
param(
    [Parameter(Mandatory)][string]$Loader,
    [ValidateSet('cpu','late','stream','host','guest','pair','reference','pressure','waves','loop','sequence','order')][string]$Mode = 'late',
    [string]$CpuLog,
    [switch]$CpuControl,
    [switch]$CpuCompare,
    [switch]$CpuRounds,
    [switch]$RosterSurvey,
    [ValidateRange(0,18)][int[]]$RosterCharacters = @(6, 2),
    [ValidateRange(300,18000)][int]$RosterUpdates = 3600,
    [string]$RoundSeed,
    [string]$Steam = "${env:ProgramFiles(x86)}\Steam",
    [string]$Game = "$Steam\steamapps\common\th19",
    [switch]$Navigate,
    [switch]$SinglePass,
    [switch]$Long,
    [ValidateRange(300,18000)][int]$DuelTicks,
    [switch]$HumanP1,
    [switch]$LivePair,
    [ValidateRange(0,9)][int]$Delay,
    [string[]]$ReferenceTape,
    [string]$P1Log,
    [string]$DuelLog,
    [switch]$ProbeFreeze,
    [switch]$WithReference,
    [switch]$Fire
)
$ErrorActionPreference = 'Stop'
if ($RosterSurvey -and ($Mode -ne 'cpu' -or $CpuLog)) { throw 'Use -RosterSurvey with an unrecorded CPU duel.' }
if ($RosterSurvey -and $RosterCharacters.Count -ne 2) { throw 'Choose two character IDs for the roster survey.' }
if ($CpuRounds -and (!$CpuLog -or $CpuControl -or $CpuCompare)) { throw 'Use -CpuRounds with -CpuLog alone' }
if ($CpuCompare -and (!$CpuLog -or $CpuControl)) { throw 'Use -CpuCompare with -CpuLog only' }
if ($CpuControl -and !$CpuLog) { throw '-CpuControl requires a CPU recording' }
if ($CpuLog) {
    if ($Mode -ne 'cpu') { throw 'Use -CpuLog with -Mode cpu' }
    $CpuLog = (Get-Item -LiteralPath $CpuLog).FullName
    $source = & "$PSScriptRoot\verify-cpu.ps1" -Log $CpuLog
}
if ($WithReference -and $Mode -ne 'pair') { throw 'Use -WithReference with -Mode pair' }
if ($Mode -in 'cpu','pair') { $Navigate = $true }
$manualDelay = $PSBoundParameters.ContainsKey('Delay')
if ($manualDelay -and !$LivePair -and !$ReferenceTape) { throw 'Use -Delay with -LivePair' }
if ($LivePair -and ($Mode -ne 'pair' -or !$DuelTicks -or $DuelLog -or $P1Log)) {
    throw 'Use -LivePair with -Mode pair and -DuelTicks, without recordings'
}
if ($ReferenceTape -and ($Mode -ne 'reference' -or !$DuelTicks -or $ReferenceTape.Count -ne $DuelTicks -or $HumanP1 -or
    @($ReferenceTape | Where-Object {
        $_ -notmatch '^\[(0|[1-9][0-9]{0,2}),(0|[1-9][0-9]{0,2})\]$' -or
        [int]$Matches[1] -gt 255 -or [int]$Matches[2] -gt 255
    }).Count)) { throw 'Invalid reference tape' }
if ($P1Log) {
    if (!$HumanP1 -or $RoundSeed) { throw 'Use -P1Log with -HumanP1 and omit -RoundSeed' }
    $buttons = [Collections.Generic.List[byte]]::new()
    $index = 0
    foreach ($line in [IO.File]::ReadLines((Get-Item -LiteralPath $P1Log).FullName)) {
        $row = ConvertFrom-Json -InputObject $line
        if ($row.event -eq 'network_start') {
            if (!$row.reference -or !$row.human_p1 -or $row.delay -ne 1 -or $RoundSeed) { throw 'Expected a human reference trace' }
            $RoundSeed = $row.seed -join ','
        }
        if ($row.event -eq 'network_tick') {
            if (!$RoundSeed -or $row.index -ne $index -or $row.next.Count -ne 2) { throw 'Broken recorded input sequence' }
            if ($index -gt 0) { $buttons.Add([byte]$row.next[0]) }
            $index++
            if ($buttons.Count -eq $DuelTicks) { break }
        }
    }
    if (!$buttons.Count) { throw 'No P1 input in recording' }
}
if ($HumanP1 -and !$LivePair -and (!$DuelTicks -or $Mode -ne 'reference')) { throw 'Use -HumanP1 with a reference or live duel' }
if ($DuelTicks -and ($Long -or (!$LivePair -and $Mode -ne 'reference'))) { throw 'Use reference or live duel mode without -Long' }
if ($ProbeFreeze -and !$DuelLog) { throw 'Use -ProbeFreeze with a reference -DuelLog' }
if ($DuelLog) {
    if ($Mode -ne 'pair' -or $RoundSeed -or $DuelTicks -or $WithReference -or $Long) {
        throw 'Use -DuelLog with pair alone. Seed, duration and on-time comparison come from the log.'
    }
    $DuelLog = (Get-Item -LiteralPath $DuelLog).FullName
    $source = & "$PSScriptRoot\verify-network.ps1" -Mode reference -Log $DuelLog
    if ($source.Delay -ne 1) { throw 'DuelLog playback requires a one-frame reference' }
    if ($source.HeldRoundFrames -and !$ProbeFreeze) { throw 'Use -ProbeFreeze to test paired rollback through recorded cut-ins.' }
    $RoundSeed = $source.RoundSeed
    $DuelTicks = $source.Ticks - 18
    $tape = [Collections.Generic.List[string]]::new()
    foreach ($line in [IO.File]::ReadLines($DuelLog)) {
        $row = ConvertFrom-Json -InputObject $line
        if ($row.event -eq 'network_start' -and !$row.duel) { throw 'Expected a duel recording' }
        if ($row.event -eq 'network_tick' -and $row.index -ge 1 -and $row.index -le $DuelTicks) {
            $tape.Add("[$($row.next -join ',')]")
        }
    }
    if ($tape.Count -ne $DuelTicks) { throw 'Missing duel inputs' }
}
if (($Long -or $RoundSeed) -and (!$Navigate -or $Mode -notin 'host','guest','pair','reference')) { throw 'Long runs and seeds require automated network navigation' }
if ($Mode -eq 'reference' -and !$RoundSeed) { throw 'Reference requires a round seed' }
if ($RoundSeed) {
    if ($RoundSeed -notmatch '^[0-9]+(,[0-9]+){3}$') { throw 'Expected four unsigned decimal seed words' }
    $values = [uint32[]]($RoundSeed.Split(','))
    foreach ($id in 0,2) {
        if ($values[$id] -eq 0 -or $values[$id] -ge 2147483647) { throw 'Invalid RNG state' }
    }
}
if ($SinglePass -and $Mode -notin 'host','guest','pair') { throw 'Use -SinglePass only with host, guest or pair' }
if ($Fire -and $Mode -in 'cpu','host','guest','reference','pair') { throw 'The network lab scripts both players. Omit -Fire.' }
if ($Fire -and !$Navigate) { throw 'Use -Navigate with -Fire' }
$repo = Split-Path -Parent $PSScriptRoot
$Loader = (Get-Item -LiteralPath $Loader).FullName
$Game = (Get-Item -LiteralPath $Game).FullName
$exe = Join-Path $Game 'th19.exe'
$mods = Join-Path $Game 'modules'
$logPath = Join-Path $mods 'prism-lab.jsonl'
$proxy = Join-Path $Game 'd3d9.dll'
$plugin = Join-Path $mods 'th19_prism.dll'
$hash = 'D374D4B9FEE99052D74B2F1899BB9DFF540E891F205B9434DBB4A04320A39A3C'
if ((Get-FileHash -LiteralPath $Loader).Hash -ne $hash -or
    (Get-FileHash -LiteralPath $exe).Hash -ne 'fe8b1584420d3c2cca08d66f3ab54d0b7a0b383f18a2eae5b3c9607f67405b72') {
    throw 'Expected the tested th19loader and Steam v1.10c'
}
$cfg = [IO.File]::ReadAllBytes("$env:APPDATA\ShanghaiAlice\th19\th19.cfg")
if ($cfg.Length -ne 256 -or [BitConverter]::ToUInt32($cfg, 0) -ne 0x190006 -or
    $cfg[196] -ge 2 -or $cfg[197] -ge 3 -or $cfg[198] -ge 2 -or
    $cfg[199] -ge 10 -or $cfg[200] -ge 3 -or $cfg[201] -ge 3) {
    throw 'Unrecognized th19.cfg. Save settings with v1.10c custom.exe.'
}
if ($cfg[209] -band 1) { throw "Uncheck 'Ask each startup time' in custom.exe before testing." }
if ($Mode -eq 'pair' -and $cfg[199] -lt 3) {
    throw 'The two-game lab needs windowed or borderless mode. Use custom.exe to change it.'
}
Push-Location -LiteralPath $repo
try {
    cargo build --locked --release -p prism-th19 --target i686-pc-windows-msvc --features offline-lab
    if ($LASTEXITCODE) { throw 'Lab build failed' }
    $lab = (Get-Item 'target\i686-pc-windows-msvc\release\prism_th19.dll').FullName
    $pluginHash = (Get-FileHash -LiteralPath $lab).Hash
    $archive = (New-Item -ItemType Directory -Path "target\lab-$Mode-$(Get-Date -Format 'yyyyMMdd-HHmmss')").FullName
} finally { Pop-Location }
if ((Get-Process th19 -ErrorAction SilentlyContinue) -or (Test-Path -LiteralPath $mods) -or
    (Test-Path -LiteralPath $proxy) -or (Get-Item -LiteralPath $Game).LinkType) {
    throw 'Expected a closed game with no modules folder or d3d9.dll'
}
New-Item -ItemType Directory -Path $mods | Out-Null
try {
    [IO.File]::Copy($lab, $plugin)
    $auto = $Navigate -and $Mode -in 'cpu','host','guest','pair','reference'
    $marker = if ($Mode -eq 'pair') { 'offline-host' } else { "offline-$Mode" }
    if ($RosterSurvey) { $marker = 'offline-roster' }
    if ($CpuLog) {
        $marker = if ($CpuRounds) { 'offline-rounds' } elseif ($CpuControl) { 'offline-control' } elseif ($CpuCompare) { 'offline-compare' } else { 'offline-playback' }
        [IO.File]::Copy($CpuLog, "$mods\cpu-source.jsonl")
    }
    if ($SinglePass) { $marker += '-single' }
    if ($auto) { $marker += '-auto' }
    if ($RosterSurvey) {
        $survey = @{ picks = $RosterCharacters; updates = $RosterUpdates } | ConvertTo-Json -Compress
        $marker += "`n$survey"
    }
    if ($LivePair) { $marker += "`nlive=$DuelTicks" }
    elseif ($DuelTicks) { $marker += "`nduel=$DuelTicks" }
    if ($manualDelay) { $marker += "`ndelay=$Delay" }
    if ($ReferenceTape) { $marker += "`ntape=[$($ReferenceTape -join ',')]" }
    if ($HumanP1) { $marker += "`nhuman" }
    if ($P1Log) { $marker += "`np1=[$($buttons -join ',')]" }
    if ($DuelLog) { $marker += "`ntape=[$($tape -join ',')]" }
    if ($Long) { $marker += "`nlong" }
    if ($Mode -eq 'pair') {
        $token = [guid]::NewGuid().ToString('N')
        $marker += "`npair=0,$token"
    }
    $first = $marker
    if ($RoundSeed) { $first += "`nseed=[$($values -join ',')]" }
    Set-Content -LiteralPath "$mods\prism-lab.txt" -Encoding Ascii -Value $first
    [IO.File]::Copy($Loader, $proxy)
    Start-Process -FilePath "$Steam\steam.exe" -ArgumentList '-applaunch','2400340' -WindowStyle Hidden
    if ($auto) {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            Start-Sleep -Milliseconds 100
            $startup = Get-Item -LiteralPath $logPath -ErrorAction SilentlyContinue
        } until (($startup -and $startup.Length) -or $timer.Elapsed.TotalSeconds -ge 20)
    } else {
        Start-Sleep -Seconds 8
    }
    $process = Get-Process th19
    $session = Get-Content -LiteralPath $logPath -TotalCount 1 | ConvertFrom-Json
    if ($process.Path -ne $exe -or $session.event -ne 'offline_lab_loaded' -or $session.pid -ne $process.Id) {
        throw 'Unexpected game or loader'
    }
    if ($Mode -eq 'pair') {
        if (!$session.port) { throw 'Missing local host port' }
        $second = $marker.Replace('offline-host','offline-guest').Replace('pair=0,',"pair=$($session.port),")
        Set-Content -LiteralPath "$mods\prism-lab.txt" -Encoding Ascii -Value $second
        $info = New-Object System.Diagnostics.ProcessStartInfo
        $info.FileName = $exe
        $info.WorkingDirectory = $Game
        $info.UseShellExecute = $false
        $info.WindowStyle = 'Hidden'
        $info.EnvironmentVariables['SteamAppId'] = '2400340'
        $info.EnvironmentVariables['SteamGameId'] = '2400340'
        $guest = [System.Diagnostics.Process]::Start($info)
        Write-Output "Host $($process.Id) and guest $($guest.Id)"
        $guest.WaitForExit()
        Write-Output "Guest exit code $($guest.ExitCode)"
    }
    try {
        if ($Navigate -and !$auto) { & "$PSScriptRoot\play-lab.ps1" -Fire:$Fire }
    } catch { Write-Warning $_.Exception.Message }
    if (!$process.WaitForExit(120000 + 30 * $DuelTicks + 360000 * [int]($Mode -eq 'cpu') + 900000 * [int]$CpuRounds.IsPresent)) {
        Write-Warning 'Lab still open. Waiting for the game to close before archiving.'
        $process.WaitForExit()
    }
} finally {
    if (Get-Process th19 -ErrorAction SilentlyContinue) {
        Write-Warning "Game still running. Leaving the lab in $Game until it closes."
    } elseif ((Get-Item -LiteralPath $mods).LinkType -or
        (Get-ChildItem -LiteralPath $mods -Force | Where-Object { $_.LinkType -or $_.PSIsContainer -or
            $_.Name -notin 'cpu-source.jsonl','prism-lab.jsonl','prism-guest.jsonl','prism-lab.txt','th19_prism.dll' }) -or
        ((Test-Path -LiteralPath $plugin) -and (Get-FileHash -LiteralPath $plugin).Hash -ne $pluginHash) -or
        ((Test-Path -LiteralPath $proxy) -and (Get-FileHash -LiteralPath $proxy).Hash -ne $hash)) {
        throw 'Unexpected files. Lab left in place.'
    } else {
        if (Test-Path -LiteralPath $proxy) { Move-Item -LiteralPath $proxy -Destination $archive }
        Move-Item -LiteralPath $mods -Destination $archive
        Write-Output $archive
    }
}
$logPath = Join-Path $archive 'modules\prism-lab.jsonl'
Get-Content -LiteralPath $logPath -Tail 2
if ($null -ne $process.ExitCode -and $process.ExitCode -ne 0) { throw "Lab failed with exit code $($process.ExitCode)" }
if ($Mode -eq 'cpu') {
    if ($RosterSurvey) {
        Select-String -LiteralPath $logPath -Pattern '"event":"(roster_object|roster_survey_complete|cpu_end)"' |
            ForEach-Object { $_.Line }
        $end = Get-Content -LiteralPath $logPath -Tail 1 | ConvertFrom-Json
        if ($end.event -notin 'roster_survey_complete', 'cpu_end') { throw 'Incomplete roster survey' }
        return
    }
    if ($CpuLog) {
        $end = Get-Content -LiteralPath $logPath -Tail 1 | ConvertFrom-Json
        if ($CpuRounds) {
            if ($end.event -ne 'rounds_complete' -or $end.score -notcontains 2) { throw 'Incomplete round transition' }
            python "$PSScriptRoot/verify-rounds.py" $logPath
            if ($LASTEXITCODE) { throw 'Invalid match recording' }
            return
        }
        if ($CpuCompare) {
            if ($end.event -ne 'comparison_complete' -or $end.updates -ne [math]::Min(1200,[int]$source.Updates)) { throw 'Incomplete CPU comparison' }
            return
        }
        if ($CpuControl) {
            if ($end.event -ne 'control_complete' -or $end.different -ne 0 -or $end.updates -ne [math]::Min(1200,[int]$source.Updates)) { throw 'CPU control mismatch or incomplete trace' }
            return
        }
        if ($end.event -ne 'playback_complete' -or $end.matched -ne $source.Updates) { throw 'Incomplete CPU playback' }
        return
    }
    & "$PSScriptRoot\verify-cpu.ps1" -Log $logPath
    return
}
if ($Mode -in 'late','stream') {
    $rows = & "$PSScriptRoot\verify-late.ps1" -Log $logPath -Stream:($Mode -eq 'stream') -RequireFire:$Fire
    $rows | Measure-Object -Property Depth,Spawns,Removed,DifferentBirthTicks,DifferentEnemyTicks,
        DifferentCombatTicks,Cancelled,LiveDraws,CorrectionUs,ThroughReplayUs -Sum -Minimum -Maximum | Format-Table Property,Count,Sum,Minimum,Maximum
} elseif ($Mode -eq 'pair') {
    $guestLog = Join-Path $archive 'modules\prism-guest.jsonl'
    if ($guest.ExitCode -ne 0 -or (Get-Content -LiteralPath $guestLog -TotalCount 1 | ConvertFrom-Json).pid -ne $guest.Id) {
        Get-Content -LiteralPath $guestLog -Tail 2
        throw 'Unexpected guest process or guest failure'
    }
    $verify = @{ HostLog=$logPath; GuestLog=$guestLog; SinglePass=$SinglePass; RequirePair=$true }
    if ($DuelLog) { $verify.ReferenceLog=$DuelLog }
    $replay = @{}
    if ($WithReference -and $LivePair) {
        $inputs = [Collections.Generic.List[string]]::new()
        $pair = & "$PSScriptRoot\verify-sync.ps1" @verify -InputSink $inputs
        $replay = @{ DuelTicks=$DuelTicks; ReferenceTape=$inputs.ToArray(); Delay=$pair.Delay }
    } else {
        $pair = & "$PSScriptRoot\verify-sync.ps1" @verify
    }
    if ($WithReference) {
        $comparison = & $PSCommandPath -Loader $Loader -Steam $Steam -Game $Game -Mode reference -RoundSeed $pair.Seed -Navigate -Long:$Long @replay
        $reference = $comparison[-1]
        if ($reference.Seat -ne 'reference') { throw 'Missing on-time run' }
        Write-Output $reference.Log
        & "$PSScriptRoot\verify-sync.ps1" @verify -ReferenceLog $reference.Log
    } else {
        $pair
    }
} elseif ($Mode -in 'host','guest','reference') {
    if ($HumanP1 -and ((Get-Content -LiteralPath $logPath -Tail 2)[0] | ConvertFrom-Json).event -eq 'recording_knockout') {
        Write-Output "Final life lost. Saved partial input recording for -P1Log at $logPath"
        return
    }
    & "$PSScriptRoot\verify-network.ps1" -Log $logPath -Mode $Mode -SinglePass:$SinglePass
} elseif ($Mode -eq 'order') {
    & "$PSScriptRoot\verify-order.ps1" -Log $logPath
} else {
    & "$PSScriptRoot\verify-replay.ps1" -Log $logPath
}
