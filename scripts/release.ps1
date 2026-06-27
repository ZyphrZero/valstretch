param(
    [switch]$SkipTests,
    [switch]$Pack
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$cargoToml = Join-Path $repoRoot "Cargo.toml"
$manifest = Get-Content -LiteralPath $cargoToml -Raw
$versionMatch = [regex]::Match($manifest, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) {
    throw "Could not read package version from Cargo.toml"
}

$version = $versionMatch.Groups[1].Value
$packageName = "valstretch-$version-windows-x64"
$distDir = Join-Path $repoRoot "dist"
$stagingRoot = Join-Path $distDir ".staging"
$stagingDir = Join-Path $stagingRoot "$packageName-$([guid]::NewGuid().ToString('N'))"
$workDir = Join-Path $stagingDir $packageName
$zipPath = Join-Path $distDir "$packageName.zip"
$plainExeSource = Join-Path $repoRoot "target\release\valstretch.exe"
$packedExeSource = Join-Path $repoRoot "target\release\valstretch.vmp.exe"
$exeSource = $(if ($Pack) { $packedExeSource } else { $plainExeSource })
$exeDest = Join-Path $workDir "valstretch.exe"
$checksumsPath = Join-Path $distDir "SHA256SUMS.txt"

function Assert-ChildPath {
    param(
        [string]$Child,
        [string]$Parent
    )

    $childFull = [System.IO.Path]::GetFullPath($Child)
    $parentFull = [System.IO.Path]::GetFullPath($Parent).TrimEnd([System.IO.Path]::DirectorySeparatorChar, [System.IO.Path]::AltDirectorySeparatorChar)
    $prefix = $parentFull + [System.IO.Path]::DirectorySeparatorChar
    if (-not $childFull.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to operate outside dist directory: $childFull"
    }
}

function Remove-PathWithRetry {
    param(
        [string]$Path,
        [switch]$Recurse
    )

    if (-not (Test-Path -LiteralPath $Path)) {
        return
    }

    $lastError = $null
    for ($i = 0; $i -lt 5; $i++) {
        try {
            if ($Recurse) {
                Remove-Item -LiteralPath $Path -Recurse -Force
            } else {
                Remove-Item -LiteralPath $Path -Force
            }
            return
        } catch {
            $lastError = $_
            Start-Sleep -Milliseconds (200 * ($i + 1))
        }
    }

    throw $lastError
}

Push-Location $repoRoot
try {
    if (-not $SkipTests) {
        cargo test
    }

    cargo build --release

    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    Assert-ChildPath -Child $workDir -Parent $stagingRoot
    Assert-ChildPath -Child $zipPath -Parent $distDir

    Remove-PathWithRetry -Path $zipPath
    Remove-PathWithRetry -Path $checksumsPath

    if (-not (Test-Path -LiteralPath $exeSource)) {
        if ($Pack) {
            throw "Packed release expects VMP-protected executable at $packedExeSource. Build/protect it first, then re-run release.ps1 -Pack."
        }
        throw "Release executable not found: $exeSource"
    }

    New-Item -ItemType Directory -Force -Path $workDir | Out-Null
    Copy-Item -LiteralPath $exeSource -Destination $exeDest
    Copy-Item -LiteralPath (Join-Path $repoRoot "README.md") -Destination (Join-Path $workDir "README.md")

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($workDir, $zipPath, [System.IO.Compression.CompressionLevel]::Optimal, $true)

    $exeHash = (Get-FileHash -LiteralPath $exeDest -Algorithm SHA256).Hash.ToLowerInvariant()
    $zipHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    @(
        "$exeHash  $packageName/valstretch.exe",
        "$zipHash  $packageName.zip"
    ) | Set-Content -LiteralPath $checksumsPath -Encoding ascii

    Write-Host "Release output:"
    Write-Host "  $zipPath"
    Write-Host "  $checksumsPath"
    Write-Host "SHA256:"
    Get-Content -LiteralPath $checksumsPath
}
finally {
    if ($null -ne $stagingDir) {
        Remove-PathWithRetry -Path $stagingDir -Recurse
    }
    if ((Test-Path -LiteralPath $stagingRoot) -and -not (Get-ChildItem -LiteralPath $stagingRoot -Force)) {
        Remove-PathWithRetry -Path $stagingRoot -Recurse
    }
    Pop-Location
}
