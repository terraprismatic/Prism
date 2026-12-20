$ErrorActionPreference = 'Stop'
$prismRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $prismRoot
try {
    cargo build --locked --release --target x86_64-pc-windows-msvc --bin prism-netplay --bin prism-check --bin prism-room-server
    if ($LASTEXITCODE -ne 0) { throw 'The launcher and server build failed.' }
    cargo build --locked --release -p prism-th19 --target i686-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw 'The 32-bit Touhou 19 probe build failed.' }

    $prismDist = New-Item -ItemType Directory -Path 'dist' -Force
    $prismPackage = Join-Path $prismDist.FullName 'Prism-preview-win64.zip'
    Compress-Archive -LiteralPath @(
        'target/x86_64-pc-windows-msvc/release/prism-netplay.exe',
        'target/x86_64-pc-windows-msvc/release/prism-check.exe',
        'target/x86_64-pc-windows-msvc/release/prism-room-server.exe',
        'target/i686-pc-windows-msvc/release/prism_th19.dll',
        'deploy/turnserver.conf.example',
        'README.md',
        'docs',
        'LICENSE'
    ) -DestinationPath $prismPackage -Force
    Write-Output $prismPackage
} finally {
    Pop-Location
}
