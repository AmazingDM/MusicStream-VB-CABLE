# Build a fresh single-file Windows release. Leave previous versions untouched.
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    . "$PSScriptRoot\msvc.ps1"
    $artifacts = cargo build --locked --release --target x86_64-pc-windows-msvc -p musicstream --message-format=json-render-diagnostics
    if ($LASTEXITCODE) { throw "cargo build failed ($LASTEXITCODE)" }
    # Follow Cargo's actual output, including CARGO_TARGET_DIR or user config overrides.
    $release = $artifacts | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'MusicStream' -and $_.executable } |
        Select-Object -ExpandProperty executable -First 1
    if (-not $release) { throw 'Cargo did not produce MusicStream.exe' }
    $version = (Get-Item -LiteralPath $release).VersionInfo.ProductVersion
    if (-not $version) { throw "Missing ProductVersion in $release" }
    $base = "MusicStream-$version-win64"
    $dist = Join-Path (Split-Path -Parent $PSScriptRoot) 'dist'
    $folder = Join-Path $dist $base
    $null = New-Item -ItemType Directory -Path $folder -Force
    $exe = Join-Path $folder 'MusicStream.exe'
    Copy-Item -LiteralPath $release -Destination $exe -Force
    $zip = Join-Path $dist "$base.zip"
    Compress-Archive -LiteralPath $exe -DestinationPath $zip -Force
    $asset = Join-Path $dist "$base.exe"
    Copy-Item -LiteralPath $exe -Destination $asset -Force
    Get-Item -LiteralPath $exe,$zip,$asset | Select-Object FullName,Length
} finally {
    Pop-Location
}
