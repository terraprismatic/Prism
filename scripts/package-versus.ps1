# Package the experimental v1.10c trial separately from the public preview.
param([string]$LoaderSource = 'target/juno-ref', [switch]$EnemyArena)
$ErrorActionPreference = 'Stop'
$stage = $null
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    $prismRevision = git rev-parse HEAD
    if ($LASTEXITCODE) { throw 'Could not identify the Prism revision' }
    $prismChanges = git status --porcelain
    if ($LASTEXITCODE) { throw 'Could not check for local Prism changes' }
    $buildId = $prismRevision.Substring(0, 8)
    if ($prismChanges) {
        $buildId += '-dirty'
    }

    $adapterFeature = 'offline-lab'
    if ($EnemyArena) {
        $adapterFeature = 'enemy-arena'
        $buildId += '-arena'
    }
    $revision = 'db097d8898623283d48a820acc121303cd60f8dc'
    $source = (Get-Item -LiteralPath $LoaderSource).FullName
    if ((git -C $source rev-parse HEAD) -ne $revision -or (git -C $source status --porcelain --untracked-files=no)) {
        throw "Use a clean progre/junowen checkout at $revision"
    }
    $loader = Join-Path $source 'target/i686-pc-windows-msvc/release/d3d9.dll'
    if ((Get-FileHash -LiteralPath $loader).Hash -ne 'D374D4B9FEE99052D74B2F1899BB9DFF540E891F205B9434DBB4A04320A39A3C') {
        throw 'Unexpected th19loader binary'
    }
    cargo build --locked --release --target x86_64-pc-windows-msvc -p prism-netplay --bin prism-versus
    if ($LASTEXITCODE) { throw 'Trial launcher build failed' }
    cargo build --locked --release --target i686-pc-windows-msvc -p prism-th19 --features $adapterFeature
    if ($LASTEXITCODE) { throw 'Trial module build failed' }
    $stageRoot = (Get-Item -LiteralPath 'target').FullName
    $stage = (New-Item -ItemType Directory -Path (Join-Path $stageRoot ('versus-package-' + [guid]::NewGuid()))).FullName
    $dist = (New-Item -ItemType Directory -Path dist -Force).FullName
    $package = Join-Path $dist "Prism-Versus-Trial-win64-$buildId.zip"
    Copy-Item -LiteralPath $loader -Destination "$stage/th19loader.dll"
    Copy-Item -LiteralPath "$source/LICENSE" -Destination "$stage/th19loader-LICENSE.txt"
    git -C $source archive --format=zip "--output=$stage/th19loader-source.zip" $revision
    if ($LASTEXITCODE) { throw 'Could not include th19loader sources' }
    Copy-Item -LiteralPath 'target/x86_64-pc-windows-msvc/release/prism-versus.exe' -Destination $stage
    Copy-Item -LiteralPath 'target/i686-pc-windows-msvc/release/prism_th19.dll' -Destination "$stage/th19_prism.dll"
    Copy-Item -LiteralPath 'LICENSE' -Destination "$stage/Prism-LICENSE.txt"
    Copy-Item -LiteralPath 'docs/private-trial.md' -Destination "$stage/START-HERE.txt"
    @(
        $buildId
        "Prism revision $prismRevision"
        "Adapter feature $adapterFeature"
    ) | Set-Content -LiteralPath "$stage/BUILD.txt" -Encoding ascii
    Compress-Archive -LiteralPath (Get-ChildItem -LiteralPath $stage -File).FullName -DestinationPath $package -Force
    Get-FileHash -LiteralPath $package
} finally {
    Pop-Location
    if ($stage) {
        try {
            if (Test-Path -LiteralPath $stage) {
                $root = Get-Item -LiteralPath $stageRoot
                $directory = Get-Item -LiteralPath $stage
                $reparsePoint = [IO.FileAttributes]::ReparsePoint
                if ($directory.PSIsContainer -and
                    $directory.Parent.FullName -eq $root.FullName -and
                    !(($directory.Attributes -bor $root.Attributes) -band $reparsePoint)) {
                    Remove-Item -LiteralPath $directory.FullName -Recurse -Force
                } else {
                    Write-Warning "Could not safely clean the temporary packaging directory $stage"
                }
            }
        } catch {
            Write-Warning "Could not remove the temporary packaging directory $stage. $_"
        }
    }
}
