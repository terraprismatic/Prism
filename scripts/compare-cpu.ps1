# Three sequential Steam runs. Keep TH19 closed and the controls idle.
param([Parameter(Mandatory)][string]$Loader,[Parameter(Mandatory)][string]$CpuLog)
$ErrorActionPreference = 'Stop'
$test = @{ Loader=$Loader; CpuLog=$CpuLog; Mode='cpu' }
$logs = foreach ($mode in 'control','first','second') {
    if ($mode -ne 'control') { Start-Sleep -Seconds 5 }
    $result = & "$PSScriptRoot\run-lab.ps1" @test -CpuControl:($mode -eq 'control') -CpuCompare:($mode -ne 'control')
    $folder = $result | Where-Object { $_ -is [string] -and $_ -match 'lab-cpu-\d{8}-\d{6}$' }
    if (@($folder).Count -ne 1) { throw "Missing $mode archive" }
    Join-Path $folder 'modules\prism-lab.jsonl'
}
$logs
python "$PSScriptRoot\verify-playback.py" @logs
if ($LASTEXITCODE) { throw 'Playback verification failed' }
