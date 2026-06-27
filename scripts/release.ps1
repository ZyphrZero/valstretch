param(
    [switch]$SkipTests,
    [switch]$Pack,
    [string]$UpxPath = $env:UPX_PATH,
    [string]$UpxOptions = $(if ($env:UPX_OPTIONS) { $env:UPX_OPTIONS } else { "--best --lzma" }),
    [string]$UpxVersion = $(if ($env:UPX_VERSION) { $env:UPX_VERSION } else { "5.2.0" }),
    [string]$UpxSha256 = $env:UPX_SHA256,
    [switch]$UpxSkipVerify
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
$exeSource = Join-Path $repoRoot "target\release\valstretch.exe"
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

function Get-UpxCacheDir {
    param([string]$Version)

    # 缓存到项目 target 目录下（已被 .gitignore 忽略），与其它构建产物放在一起；
    # cargo clean 会一并清理，下次 -Pack 时自动重新下载。
    return (Join-Path $repoRoot "target\upx\$Version")
}

function Invoke-WebDownload {
    # 统一下载入口：兼容 Windows PowerShell 5.1 与 PowerShell 7+，
    # 临时关闭进度条以避免 PS 5.1 下 Invoke-WebRequest 进度条拖慢下载。
    param(
        [Parameter(Mandatory = $true)][string]$Uri,
        [Parameter(Mandatory = $true)][string]$OutFile
    )

    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    } catch {
        # PowerShell 7+ 无此 API，忽略；5.1 设置失败也不阻断后续请求。
    }

    $previousProgress = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'
    try {
        Invoke-WebRequest -Uri $Uri -OutFile $OutFile -UseBasicParsing
    } finally {
        $ProgressPreference = $previousProgress
    }
}

# UPX 版本 → 官方 win64 资产的 SHA256（取自 GitHub 服务端 release digest，等价可信）。
# 升级 UPX 默认版本时在此追加一行，或用 -UpxSha256 / -UpxSkipVerify 显式指定。
$script:UpxKnownHashes = @{
    '5.2.0' = 'b471ebf1b7f20f4a89150264ed9a008a2a5bfd247f3c6d1184a75bb59ca08f5d'
}

function Install-Upx {
    param(
        [string]$Version,
        [string]$Sha256,
        [switch]$SkipVerify
    )

    $cacheDir = Get-UpxCacheDir -Version $Version
    $exePath = Join-Path $cacheDir "upx.exe"
    if (Test-Path -LiteralPath $exePath) {
        return $exePath
    }

    $archiveName = "upx-$Version-win64.zip"

    # 官方 release 的 win64 资产地址是确定性的：直接拼出，不走 api.github.com
    # （未认证 API 60 次/小时极易被限流 403；下载端点 releases/download 不受该限制）。
    $downloadUrl = "https://github.com/upx/upx/releases/download/v$Version/$archiveName"

    # 期望哈希：显式 -UpxSha256 优先，否则查内置版本注册表；都没有则要求显式指定或跳过校验。
    $expectedHash = $null
    if (-not $SkipVerify) {
        if ($Sha256) {
            if ($Sha256 -match '^[0-9a-fA-F]{64}$') {
                $expectedHash = $Sha256.ToLowerInvariant()
            } else {
                throw "-UpxSha256 / UPX_SHA256 must be 64 hex chars (sha256). Got: $Sha256"
            }
        } elseif ($script:UpxKnownHashes.ContainsKey($Version)) {
            $expectedHash = $script:UpxKnownHashes[$Version]
        } else {
            throw "No known SHA256 for UPX $Version. Pass -UpxSha256 <hash> (from the GitHub release digest), or -UpxSkipVerify to bypass. Set UPX_PATH to a trusted local upx.exe to skip download entirely."
        }
    }

    Write-Host "UPX not found locally. Downloading UPX $Version from GitHub ..."
    Write-Host "  $downloadUrl"

    $tmpRoot = Join-Path ([System.IO.Path]::GetTempPath()) "valstretch-upx-$([guid]::NewGuid().ToString('N'))"
    New-Item -ItemType Directory -Force -Path $tmpRoot | Out-Null
    $tmpZip = Join-Path $tmpRoot $archiveName
    try {
        Invoke-WebDownload -Uri $downloadUrl -OutFile $tmpZip
        if (-not (Test-Path -LiteralPath $tmpZip)) {
            throw "UPX download produced no file: $tmpZip"
        }

        if ($expectedHash) {
            $actualHash = (Get-FileHash -LiteralPath $tmpZip -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actualHash -ne $expectedHash) {
                throw "UPX checksum mismatch for $archiveName (expected $expectedHash, got $actualHash). Aborting; set UPX_PATH to a trusted local upx.exe to bypass."
            }
            Write-Host "  Verified SHA256: $actualHash"
        } else {
            Write-Warning "UPX checksum verification skipped (-UpxSkipVerify)."
        }

        Expand-Archive -LiteralPath $tmpZip -DestinationPath $tmpRoot -Force
        $foundExe = Get-ChildItem -LiteralPath $tmpRoot -Recurse -Filter "upx.exe" | Select-Object -First 1
        if (-not $foundExe) {
            throw "upx.exe not found inside downloaded UPX archive"
        }

        New-Item -ItemType Directory -Force -Path $cacheDir | Out-Null
        Copy-Item -LiteralPath $foundExe.FullName -Destination $exePath -Force
        Write-Host "  Installed UPX $Version to $exePath"
        return $exePath
    } finally {
        Remove-PathWithRetry -Path $tmpRoot -Recurse
    }
}

function Find-Upx {
    param(
        [string]$ExplicitPath,
        [string]$Version
    )

    if ($ExplicitPath) {
        if (-not (Test-Path -LiteralPath $ExplicitPath)) {
            throw "UPX_PATH does not exist: $ExplicitPath"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }

    $cmd = Get-Command "upx.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $cachedExe = Join-Path (Get-UpxCacheDir -Version $Version) "upx.exe"
    if (Test-Path -LiteralPath $cachedExe) {
        return $cachedExe
    }

    return (Install-Upx -Version $Version -Sha256 $UpxSha256 -SkipVerify:$UpxSkipVerify)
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

    New-Item -ItemType Directory -Force -Path $workDir | Out-Null
    Copy-Item -LiteralPath $exeSource -Destination $exeDest
    Copy-Item -LiteralPath (Join-Path $repoRoot "README.md") -Destination (Join-Path $workDir "README.md")

    if ($Pack) {
        $upx = Find-Upx -ExplicitPath $UpxPath -Version $UpxVersion

        $optionList = @()
        if ($UpxOptions.Trim()) {
            $optionList = $UpxOptions -split "\s+"
        }

        Write-Host "Packing executable with UPX: $($optionList -join ' ')"
        & $upx @optionList $exeDest
        if ($LASTEXITCODE -ne 0) {
            throw "UPX packing failed with exit code $LASTEXITCODE"
        }

        & $upx -t $exeDest
        if ($LASTEXITCODE -ne 0) {
            throw "UPX packed executable test failed with exit code $LASTEXITCODE"
        }
    }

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
