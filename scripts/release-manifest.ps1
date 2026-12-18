# Publish a small mirror of the Release API fields for rate-limited clients.
param(
    [Parameter(Mandatory)][ValidatePattern('^v\d+\.\d+\.\d+$')][string]$Tag,
    [string]$Notes = ''
)
$ErrorActionPreference = 'Stop'
$version = $Tag.Substring(1)
$exe = Get-Item -LiteralPath "MusicStream-$version-win64.exe"
if ($exe.VersionInfo.ProductVersion -cne $version) { throw "Tag $Tag does not match EXE version" }
$zip = [IO.Compression.ZipFile]::OpenRead([IO.Path]::ChangeExtension($exe.FullName, '.zip'))
try {
    if ($zip.Entries.Count -ne 1 -or $zip.Entries[0].FullName -cne 'MusicStream.exe') {
        throw 'Unexpected ZIP contents'
    }
    $stream = $zip.Entries[0].Open()
    try { $packedHash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
    finally { $stream.Dispose() }
} finally { $zip.Dispose() }
$hash = (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
if ($packedHash -ne $hash) { throw 'ZIP and update executable differ' }
@{
    tag_name = $Tag
    draft = $false
    prerelease = $false
    body = $Notes
    assets = @(@{ name = $exe.Name; size = $exe.Length; digest = "sha256:$hash" })
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath MusicStream.json -Encoding utf8NoBOM
