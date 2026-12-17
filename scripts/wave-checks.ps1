# Shared checks for the v1.10c sequence reader and corrected replay records.
function Assert-WaveNumbers($Values, $Count, $Maximum = [uint32]::MaxValue) {
    if (@($Values).Count -ne $Count) { throw 'Incomplete wave record' }
    foreach ($number in $Values) {
        if (($number -isnot [int] -and $number -isnot [long]) -or $number -lt 0 -or $number -gt $Maximum) {
            throw 'Invalid wave value'
        }
    }
}

function Assert-WaveRecord($Wave) {
    Assert-WaveNumbers $Wave.cursor 2 255
    Assert-WaveNumbers $Wave.active 2
    Assert-WaveNumbers $Wave.next 2
    Assert-WaveNumbers $Wave.selected 1
    if ($Wave.cursor[0] -eq $Wave.cursor[1] -and $Wave.next[0] -ne $Wave.next[1]) {
        throw 'Different next waves at the same cursor'
    }
}

function Get-WaveAdvances($Old, $New) {
    $advanced = @(foreach ($side in 0,1) {
        if ($Old.cursor[$side] -eq $New.cursor[$side]) {
            if ($Old.next[$side] -ne $New.next[$side]) { throw 'Changed wave without advancing' }
        } elseif ($New.cursor[$side] -eq (($Old.cursor[$side] + 1) % 256)) {
            $side
        } else { throw 'Skipped wave position' }
    })
    # Only the last selection is exposed when both sides advance together.
    if ($advanced.Count -and $New.selected -notin $Old.next[$advanced]) { throw 'Wrong selected wave' }
    $advanced
}
