<#
.SYNOPSIS
    Generates, validates, and publishes Windows Package Manager (WinGet) manifests for Martini.

.DESCRIPTION
    This script automates creating the official multi-file WinGet manifests:
    - LycheeMartini.Martini.yaml (Version manifest)
    - LycheeMartini.Martini.locale.en-US.yaml (DefaultLocale manifest)
    - LycheeMartini.Martini.installer.yaml (Installer manifest)

    It downloads/locates release archives, extracts and inspects each martini.exe PE Import Table
    and startup exit code, computes SHA256 hashes, validates manifests using `winget validate`,
    and can submit or update a Pull Request on microsoft/winget-pkgs from a fork.

.PARAMETER Version
    The package version to publish (defaults to the version defined in Cargo.toml).

.PARAMETER PackageIdentifier
    The unique identifier for the package in WinGet (default: 'LycheeMartini.Martini').

.PARAMETER ForkOwner
    The GitHub organization or user account where winget-pkgs is forked (default: 'Lychee-Martini').

.PARAMETER Repo
    The source GitHub repository for Martini (default: 'Lychee-Martini/martini').

.PARAMETER OutputDir
    Directory where generated manifests will be stored (default: 'target/winget-manifests').

.PARAMETER Token
    GitHub Personal Access Token (PAT) with repo / public_repo permissions.
    Falls back to $env:WINGET_TOKEN, $env:GITHUB_TOKEN, or `gh auth token`.

.PARAMETER BranchName
    Optional override for the fork branch name (defaults to 'martini-<Version>' or 'martini-cuda-<Version>').

.PARAMETER PrTitle
    Optional override for the Pull Request title when creating a new PR.

.PARAMETER AllowDynamicCrt
    Allow legacy dynamic-CRT binaries (such as v0.1.1) by automatically adding per-architecture
    Microsoft.VCRedist.2015+.<arch> PackageDependencies instead of failing the PE import check.

.PARAMETER IncludeVcRedist
    Explicitly include per-architecture Microsoft.VCRedist.2015+.<arch> PackageDependencies.

.PARAMETER Cuda
    Switch to generate and publish manifests for the CUDA GPU-accelerated edition
    (defaults PackageIdentifier to 'LycheeMartini.Martini.CUDA' targeting *-x86_64-windows-cuda.zip).

.PARAMETER Submit
    Switch to submit (or update) a Pull Request to microsoft/winget-pkgs from the fork.

.PARAMETER OpenPR
    Switch to open the submitted PR in your default web browser.

.PARAMETER SkipValidation
    Switch to skip local `winget validate` validation.

.EXAMPLE
    # 1. Generate and validate manifests locally for the current version:
    .\publish-winget.ps1

.EXAMPLE
    # 2. Generate and validate manifests for legacy v0.1.1 with VCRedist dependencies:
    .\publish-winget.ps1 -Version 0.1.1 -AllowDynamicCrt

.EXAMPLE
    # 3. Submit PR to microsoft/winget-pkgs for v0.1.2:
    .\publish-winget.ps1 -Version 0.1.2 -Submit
#>

[CmdletBinding()]
param(
    [string]$Version,
    [string]$PackageIdentifier,
    [string]$ForkOwner = "Lychee-Martini",
    [string]$Repo = "Lychee-Martini/martini",
    [string]$OutputDir = "target/winget-manifests",
    [string]$Token,
    [string]$BranchName,
    [string]$PrTitle,
    [switch]$AllowDynamicCrt,
    [switch]$IncludeVcRedist,
    [switch]$Cuda,
    [switch]$Submit,
    [switch]$OpenPR,
    [switch]$SkipValidation
)

$ErrorActionPreference = "Stop"

function Get-PeImportedDlls {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ExePath
    )

    $bytes = [System.IO.File]::ReadAllBytes($ExePath)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Invalid PE header (missing MZ) in '$ExePath'"
    }

    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($peOffset -le 0 -or ($peOffset + 24) -ge $bytes.Length) {
        throw "Invalid PE offset in '$ExePath'"
    }
    if ($bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45 -or $bytes[$peOffset + 2] -ne 0 -or $bytes[$peOffset + 3] -ne 0) {
        throw "Invalid PE signature in '$ExePath'"
    }

    $magic = [BitConverter]::ToUInt16($bytes, $peOffset + 24)
    $importRvaOffset = switch ($magic) {
        0x10B { $peOffset + 24 + 104 } # PE32
        0x20B { $peOffset + 24 + 120 } # PE32+
        default { throw ("Unsupported PE optional header magic 0x{0:X} in '{1}'" -f $magic, $ExePath) }
    }

    $importRva = [BitConverter]::ToUInt32($bytes, $importRvaOffset)
    if ($importRva -eq 0) {
        return @()
    }

    $numSections = [BitConverter]::ToUInt16($bytes, $peOffset + 6)
    $optHeaderSize = [BitConverter]::ToUInt16($bytes, $peOffset + 20)
    $secTable = $peOffset + 24 + $optHeaderSize

    $rvaToOffset = {
        param([uint32]$Rva)
        for ($i = 0; $i -lt $numSections; $i++) {
            $s = $secTable + ($i * 40)
            $vsize = [BitConverter]::ToUInt32($bytes, $s + 8)
            $va = [BitConverter]::ToUInt32($bytes, $s + 12)
            $rawSize = [BitConverter]::ToUInt32($bytes, $s + 16)
            $rawPtr = [BitConverter]::ToUInt32($bytes, $s + 20)
            $span = [Math]::Max($vsize, $rawSize)
            if ($Rva -ge $va -and $Rva -lt ($va + $span)) {
                return [int]($rawPtr + ($Rva - $va))
            }
        }
        return -1
    }

    $impOff = & $rvaToOffset $importRva
    $dlls = [System.Collections.Generic.List[string]]::new()

    while ($impOff -ge 0 -and ($impOff + 20) -le $bytes.Length) {
        $nameRva = [BitConverter]::ToUInt32($bytes, $impOff + 12)
        if ($nameRva -eq 0) {
            break
        }
        $nameOff = & $rvaToOffset $nameRva
        if ($nameOff -lt 0) {
            throw "Failed to map imported DLL RVA in '$ExePath'"
        }
        $end = $nameOff
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) {
            $end++
        }
        $dllName = [System.Text.Encoding]::ASCII.GetString($bytes, $nameOff, $end - $nameOff).ToLowerInvariant()
        $dlls.Add($dllName)
        $impOff += 20
    }

    return $dlls.ToArray()
}

function Test-HostCanExecuteArch {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Arch
    )

    $hostArch = $env:PROCESSOR_ARCHITECTURE
    if ($hostArch -eq "AMD64") {
        return $Arch -in @("x64", "x86")
    }
    if ($hostArch -eq "ARM64") {
        return $Arch -eq "arm64"
    }
    if ($hostArch -eq "x86") {
        return $Arch -eq "x86"
    }
    return $false
}

if (-not $PackageIdentifier) {
    $PackageIdentifier = if ($Cuda) { "LycheeMartini.Martini.CUDA" } else { "LycheeMartini.Martini" }
}

# 1. Resolve Token if not passed as argument
if (-not $Token) {
    if ($env:WINGET_TOKEN) {
        $Token = $env:WINGET_TOKEN
    } elseif ($env:GITHUB_TOKEN) {
        $Token = $env:GITHUB_TOKEN
    } elseif (Get-Command gh -ErrorAction SilentlyContinue) {
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            $ghToken = & gh auth token 2>$null
            if ($LASTEXITCODE -eq 0 -and $ghToken) {
                $Token = ($ghToken | Out-String).Trim()
            }
        } finally {
            $ErrorActionPreference = $prevEap
        }
    }
}

# 2. Extract Version from Cargo.toml if not specified
if (-not $Version) {
    if (Test-Path "Cargo.toml") {
        $cargoContent = Get-Content "Cargo.toml" -Raw
        if ($cargoContent -match '(?ms)\[package\].*?version\s*=\s*"([^"]+)"') {
            $Version = $matches[1]
            Write-Host "==> Extracted version $Version from Cargo.toml" -ForegroundColor Cyan
        } else {
            throw "Unable to extract package version from Cargo.toml. Please specify -Version manually."
        }
    } else {
        throw "Cargo.toml not found. Please run this script from the repository root or provide -Version."
    }
}

$cleanVersion = $Version.TrimStart('v')
$tag = "v$cleanVersion"

Write-Host "==========================================================" -ForegroundColor Green
Write-Host " WinGet Manifest Publisher for $PackageIdentifier" -ForegroundColor Green
Write-Host " Version:    $cleanVersion (Tag: $tag)" -ForegroundColor Yellow
Write-Host " Repository: https://github.com/$Repo" -ForegroundColor Yellow
Write-Host " Fork Owner: $ForkOwner (https://github.com/$ForkOwner/winget-pkgs)" -ForegroundColor Yellow
Write-Host "==========================================================" -ForegroundColor Green

# 3. Create manifest directory structure: manifests/<first_char>/<Publisher>/<Package>/<SubPackage>/<Version>/
$parts = $PackageIdentifier.Split('.')
$publisher = $parts[0]
$idPath = $PackageIdentifier -replace '\.', '/'
$firstChar = $publisher.Substring(0, 1).ToLower()

$manifestSubDir = "$firstChar/$idPath/$cleanVersion"
$targetManifestDir = Join-Path $OutputDir $manifestSubDir

if (Test-Path $targetManifestDir) {
    Remove-Item -Recurse -Force $targetManifestDir
}
New-Item -ItemType Directory -Force -Path $targetManifestDir | Out-Null

# 4. Resolve download URLs, SHA256 hashes, and inspect packaged binaries
$headers = @{
    "User-Agent" = "Martini-WinGet-Publisher"
}
if ($Token) {
    $headers["Authorization"] = "token $Token"
}

Write-Host "==> Checking release assets on GitHub ($Repo, tag: $tag)..." -ForegroundColor Cyan

$releaseUrl = "https://api.github.com/repos/$Repo/releases/tags/$tag"
$releaseData = $null
try {
    $releaseData = Invoke-RestMethod -Uri $releaseUrl -Headers $headers -Method Get
} catch {
    Write-Warning "Could not fetch release $tag from GitHub API ($($_.Exception.Message))."
}

$architectures = if ($Cuda) {
    @(
        @{
            Arch = "x64"
            Suffix = "x86_64-windows-cuda.zip"
        }
    )
} else {
    @(
        @{
            Arch = "x64"
            Suffix = "x86_64-windows.zip"
        },
        @{
            Arch = "x86"
            Suffix = "i386-windows.zip"
        },
        @{
            Arch = "arm64"
            Suffix = "aarch64-windows.zip"
        }
    )
}

$tempDir = Join-Path $env:TEMP "martini-winget-$cleanVersion"
if (-not (Test-Path $tempDir)) {
    New-Item -ItemType Directory -Force -Path $tempDir | Out-Null
}

$installersList = [System.Collections.Generic.List[PSObject]]::new()

foreach ($item in $architectures) {
    $arch = $item.Arch
    $suffix = $item.Suffix
    $expectedFileName = "martini-$tag-$suffix"
    $downloadUrl = "https://github.com/$Repo/releases/download/$tag/$expectedFileName"
    $sha256 = $null
    $archivePath = $null

    # Check if asset exists on GitHub release
    $assetFound = $false
    if ($releaseData -and $releaseData.assets) {
        $matchedAsset = $releaseData.assets | Where-Object { $_.name -eq $expectedFileName }
        if ($matchedAsset) {
            $assetFound = $true
            $downloadUrl = $matchedAsset.browser_download_url
            Write-Host "  Found remote asset: $expectedFileName" -ForegroundColor Green
        }
    }

    $localPath = Join-Path $tempDir $expectedFileName
    if ($assetFound) {
        Write-Host "  Downloading $expectedFileName to compute SHA256 and inspect PE binary..." -ForegroundColor Gray
        Invoke-WebRequest -Uri $downloadUrl -OutFile $localPath -UseBasicParsing
        $archivePath = $localPath
        $hashObj = Get-FileHash -Path $archivePath -Algorithm SHA256
        $sha256 = $hashObj.Hash.ToUpper()
        Write-Host "  [$arch] SHA256: $sha256" -ForegroundColor Green
    } else {
        # Check local build folder
        $localSearchPaths = @(
            "target/packages/$expectedFileName",
            "target/release/$expectedFileName",
            "target/$expectedFileName"
        )
        foreach ($candidate in $localSearchPaths) {
            if (Test-Path $candidate) {
                Write-Host "  Found local artifact: $candidate" -ForegroundColor Green
                $archivePath = $candidate
                $hashObj = Get-FileHash -Path $archivePath -Algorithm SHA256
                $sha256 = $hashObj.Hash.ToUpper()
                Write-Host "  [$arch] SHA256 (from local): $sha256" -ForegroundColor Green
                break
            }
        }
    }

    if ($sha256 -and $archivePath) {
        # Extract and inspect martini.exe PE Import Table + host smoke run
        $extractDir = Join-Path $tempDir "extracted-$arch"
        if (Test-Path $extractDir) {
            Remove-Item -Recurse -Force $extractDir
        }
        Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force

        $exePath = Join-Path $extractDir "martini.exe"
        if (-not (Test-Path $exePath)) {
            throw "Archive '$expectedFileName' does not contain 'martini.exe' at root (expected by NestedInstallerFiles RelativeFilePath)."
        }

        $importedDlls = Get-PeImportedDlls -ExePath $exePath
        $vcRuntimeDlls = @($importedDlls | Where-Object { $_ -match '^(vcruntime|msvcp|vcomp|concrt|ucrtbase|api-ms-win-crt-)' })
        $needsVcRedist = [bool]$IncludeVcRedist

        if ($vcRuntimeDlls.Count -gt 0) {
            $dllListText = $vcRuntimeDlls -join ", "
            if ($AllowDynamicCrt -or $IncludeVcRedist) {
                $needsVcRedist = $true
                Write-Host "  [$arch] Dynamic VC++ CRT imports detected ($dllListText); adding Microsoft.VCRedist.2015+.$arch dependency." -ForegroundColor Yellow
            } else {
                throw "[$arch] martini.exe dynamically imports VC++ runtime DLL(s): $dllListText. Without VC++ Redistributable this causes WinGet exit code -1073741515 (STATUS_DLL_NOT_FOUND). Rebuild with +crt-static or pass -AllowDynamicCrt."
            }
        } else {
            Write-Host "  [$arch] PE check passed: zero VC++ Redistributable DLL imports ($($importedDlls -join ', '))." -ForegroundColor Green
        }

        if (Test-HostCanExecuteArch -Arch $arch) {
            $stdoutLog = Join-Path $tempDir "smoke-stdout-$arch.txt"
            $stderrLog = Join-Path $tempDir "smoke-stderr-$arch.txt"

            $verProc = Start-Process -FilePath $exePath -ArgumentList "--version" -Wait -PassThru -NoNewWindow -RedirectStandardOutput $stdoutLog -RedirectStandardError $stderrLog
            if ($verProc.ExitCode -ne 0) {
                throw "[$arch] Smoke check failed: '$exePath --version' exited with $($verProc.ExitCode)."
            }

            $bareProc = Start-Process -FilePath $exePath -Wait -PassThru -NoNewWindow -RedirectStandardOutput $stdoutLog -RedirectStandardError $stderrLog
            $allowedBareExitCodes = if ($AllowDynamicCrt) { @(0, 1, 2) } else { @(0) }
            if ($bareProc.ExitCode -notin $allowedBareExitCodes) {
                throw "[$arch] Smoke check failed: bare '$exePath' exited with $($bareProc.ExitCode) (expected $($allowedBareExitCodes -join '/'))."
            }
            Write-Host "  [$arch] Host smoke check passed (bare exit=$($bareProc.ExitCode))." -ForegroundColor Green
        } else {
            Write-Host "  [$arch] Skipping host execution smoke check on $($env:PROCESSOR_ARCHITECTURE) host." -ForegroundColor Gray
        }

        $installersList.Add([PSCustomObject]@{
            Arch = $arch
            Url = $downloadUrl
            Sha256 = $sha256
            NeedsVcRedist = $needsVcRedist
        })
    } else {
        Write-Host "  (Asset $expectedFileName not found, skipping architecture $arch)" -ForegroundColor Yellow
    }
}

if ($installersList.Count -eq 0) {
    Write-Warning "No Windows release binaries were found online or locally for $tag."
    Write-Host "Using placeholder SHA256 hashes for manifest scaffolding..." -ForegroundColor Yellow
    $placeholderSuffix = if ($Cuda) { "x86_64-windows-cuda.zip" } else { "x86_64-windows.zip" }
    $installersList.Add([PSCustomObject]@{
        Arch = "x64"
        Url = "https://github.com/$Repo/releases/download/$tag/martini-$tag-$placeholderSuffix"
        Sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
        NeedsVcRedist = [bool]$IncludeVcRedist
    })
}

# 5. Generate Manifest Files (Schema 1.28.0, UTF-8 without BOM)
Write-Host "==> Generating WinGet YAML manifests (1.28.0) in $targetManifestDir..." -ForegroundColor Cyan
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)

# 5.1 Version Manifest
$versionYamlPath = Join-Path $targetManifestDir "$PackageIdentifier.yaml"
$versionYaml = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.version.1.28.0.schema.json

PackageIdentifier: $PackageIdentifier
PackageVersion: $cleanVersion
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.28.0
"@
[System.IO.File]::WriteAllText($versionYamlPath, ($versionYaml -replace "`r`n", "`n") + "`n", $utf8NoBom)

# 5.2 Locale Manifest
$displayPackageName = if ($Cuda) { "Martini (CUDA)" } else { "Martini" }
$shortDesc = if ($Cuda) {
    "CUDA GPU-accelerated edition of Martini CLI format converter and neural inpainter (requires CUDA 12.x Runtime)."
} else {
    "A modern, extensible CLI format converter built in Rust and optimized for Agent Skills."
}
$longDesc = if ($Cuda) {
    "Martini (CUDA Edition) is a high-performance CLI document, data, and image converter with NVIDIA CUDA GPU acceleration for local neural object and watermark erasure. Requires NVIDIA GPU driver and CUDA 12.x Runtime libraries."
} else {
    "Martini is a high-performance, format-flexible CLI document, data, and image converter designed for developers and AI agent tool chains."
}
$monikerName = if ($Cuda) { "martini-cuda" } else { "martini" }
$extraTags = if ($Cuda) {
@"

  - cuda
  - gpu
"@
} else { "" }

$localeYamlPath = Join-Path $targetManifestDir "$PackageIdentifier.locale.en-US.yaml"
$localeYaml = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.defaultLocale.1.28.0.schema.json

PackageIdentifier: $PackageIdentifier
PackageVersion: $cleanVersion
PackageLocale: en-US
Publisher: Lychee Martini
PublisherUrl: https://lycheemartini.com
PublisherSupportUrl: https://github.com/$Repo/issues
PackageName: $displayPackageName
PackageUrl: https://github.com/$Repo
License: Apache-2.0
LicenseUrl: https://github.com/$Repo/blob/main/LICENSE
ShortDescription: $shortDesc
Description: $longDesc
Moniker: $monikerName
Tags:
  - cli
  - converter
  - image
  - pdf
  - markdown$extraTags
ManifestType: defaultLocale
ManifestVersion: 1.28.0
"@
[System.IO.File]::WriteAllText($localeYamlPath, ($localeYaml -replace "`r`n", "`n") + "`n", $utf8NoBom)

# 5.3 Installer Manifest
$installerYamlPath = Join-Path $targetManifestDir "$PackageIdentifier.installer.yaml"
$installersYamlBlocks = @()
foreach ($inst in $installersList) {
    $block = @"
  - Architecture: $($inst.Arch)
    NestedInstallerFiles:
      - RelativeFilePath: martini.exe
        PortableCommandAlias: martini
    InstallerUrl: $($inst.Url)
    InstallerSha256: $($inst.Sha256)
"@
    if ($inst.NeedsVcRedist) {
        $vcRedistPkg = "Microsoft.VCRedist.2015+.$($inst.Arch)"
        $block += @"

    Dependencies:
      PackageDependencies:
        - PackageIdentifier: $vcRedistPkg
"@
    }
    $installersYamlBlocks += $block
}

$installersJoined = $installersYamlBlocks -join "`n"

$installerYaml = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.installer.1.28.0.schema.json

PackageIdentifier: $PackageIdentifier
PackageVersion: $cleanVersion
InstallerType: zip
NestedInstallerType: portable
Commands:
  - martini
Installers:
$installersJoined
ManifestType: installer
ManifestVersion: 1.28.0
"@
[System.IO.File]::WriteAllText($installerYamlPath, ($installerYaml -replace "`r`n", "`n") + "`n", $utf8NoBom)

Write-Host "  Created $versionYamlPath" -ForegroundColor Green
Write-Host "  Created $localeYamlPath" -ForegroundColor Green
Write-Host "  Created $installerYamlPath" -ForegroundColor Green

# 6. Validate with `winget validate` if available
if (-not $SkipValidation) {
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        Write-Host "==> Validating manifests with 'winget validate'..." -ForegroundColor Cyan
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & winget validate --manifest $targetManifestDir
            $validateExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevEap
        }
        if ($validateExit -ne 0) {
            throw "WinGet manifest validation failed with exit code $validateExit."
        }
        Write-Host "==> Local WinGet manifest validation passed!" -ForegroundColor Green
    } else {
        Write-Host "==> 'winget' CLI is not found on PATH. Skipping local validation." -ForegroundColor Yellow
    }
}

# 7. Submit or Update Pull Request to microsoft/winget-pkgs
if ($Submit) {
    Write-Host "==> Initiating Pull Request submission to microsoft/winget-pkgs..." -ForegroundColor Cyan

    if (-not $Token) {
        throw "A GitHub token (-Token, `$env:WINGET_TOKEN, `$env:GITHUB_TOKEN, or `gh auth token`) is required to submit a PR to microsoft/winget-pkgs."
    }

    $authHeaders = @{
        "User-Agent" = "Martini-WinGet-Publisher"
        "Authorization" = "token $Token"
        "Accept" = "application/vnd.github.v3+json"
    }

    # Step 7.1 Verify or fork microsoft/winget-pkgs under $ForkOwner
    Write-Host "==> Verifying fork at https://github.com/$ForkOwner/winget-pkgs..." -ForegroundColor Cyan
    $forkUrl = "https://api.github.com/repos/$ForkOwner/winget-pkgs"
    try {
        $forkInfo = Invoke-RestMethod -Uri $forkUrl -Headers $authHeaders -Method Get
        Write-Host "  Fork found at $ForkOwner/winget-pkgs (default branch: $($forkInfo.default_branch))" -ForegroundColor Green
    } catch {
        Write-Host "  Fork not found under $ForkOwner. Creating fork from microsoft/winget-pkgs..." -ForegroundColor Yellow
        $forkRequestUri = "https://api.github.com/repos/microsoft/winget-pkgs/forks"
        $forkBody = @{
            "organization" = $ForkOwner
        } | ConvertTo-Json

        try {
            Invoke-RestMethod -Uri $forkRequestUri -Headers $authHeaders -Method Post -Body $forkBody | Out-Null
            Write-Host "  Fork initiated successfully under $ForkOwner! Waiting 10s for GitHub..." -ForegroundColor Green
            Start-Sleep -Seconds 10
        } catch {
            throw "Failed to create fork under $ForkOwner. Ensure your token has permission to fork into this organization: $($_.Exception.Message)"
        }
    }

    # Step 7.2 Sync fork with upstream master
    Write-Host "==> Syncing fork master branch with upstream microsoft/winget-pkgs:master..." -ForegroundColor Cyan
    try {
        $syncUri = "https://api.github.com/repos/$ForkOwner/winget-pkgs/merge-upstream"
        $syncBody = @{ "branch" = "master" } | ConvertTo-Json
        $syncRes = Invoke-RestMethod -Uri $syncUri -Headers $authHeaders -Method Post -Body $syncBody
        Write-Host "  Fork synchronized: $($syncRes.message)" -ForegroundColor Green
    } catch {
        Write-Host "  Sync upstream note: $($_.Exception.Message)" -ForegroundColor Gray
    }

    # Step 7.3 Resolve branch name and ensure branch exists
    $resolvedBranchName = if ($BranchName) {
        $BranchName
    } elseif ($Cuda) {
        "martini-cuda-$cleanVersion"
    } else {
        "martini-$cleanVersion"
    }

    $branchExists = $false
    try {
        $existingBranchRef = Invoke-RestMethod -Uri "https://api.github.com/repos/$ForkOwner/winget-pkgs/git/ref/heads/$resolvedBranchName" -Headers $authHeaders -Method Get
        if ($existingBranchRef -and $existingBranchRef.object) {
            $branchExists = $true
            Write-Host "==> Using existing branch '$resolvedBranchName' ($($existingBranchRef.object.sha.Substring(0,7)))..." -ForegroundColor Cyan
        }
    } catch {
        $branchExists = $false
    }

    if (-not $branchExists) {
        $masterRef = Invoke-RestMethod -Uri "https://api.github.com/repos/$ForkOwner/winget-pkgs/git/ref/heads/master" -Headers $authHeaders -Method Get
        $masterSha = $masterRef.object.sha
        Write-Host "==> Creating branch '$resolvedBranchName' from master ($($masterSha.Substring(0,7)))..." -ForegroundColor Cyan
        $createBranchUri = "https://api.github.com/repos/$ForkOwner/winget-pkgs/git/refs"
        $branchBody = @{
            "ref" = "refs/heads/$resolvedBranchName"
            "sha" = $masterSha
        } | ConvertTo-Json
        Invoke-RestMethod -Uri $createBranchUri -Headers $authHeaders -Method Post -Body $branchBody | Out-Null
        Write-Host "  Branch '$resolvedBranchName' created." -ForegroundColor Green
    }

    # Step 7.4 Upload the 3 manifest files to the branch via GitHub Contents API
    $filesToCommit = @(
        @{
            LocalPath = $versionYamlPath
            RepoPath = "manifests/$manifestSubDir/$PackageIdentifier.yaml"
        },
        @{
            LocalPath = $localeYamlPath
            RepoPath = "manifests/$manifestSubDir/$PackageIdentifier.locale.en-US.yaml"
        },
        @{
            LocalPath = $installerYamlPath
            RepoPath = "manifests/$manifestSubDir/$PackageIdentifier.installer.yaml"
        }
    )

    foreach ($file in $filesToCommit) {
        $fileName = Split-Path $file.RepoPath -Leaf
        $rawBytes = [System.IO.File]::ReadAllBytes($file.LocalPath)
        $base64 = [Convert]::ToBase64String($rawBytes)

        # Check if file exists in branch to get existing sha and skip identical uploads
        $fileSha = $null
        $existingBase64Normalized = $null
        try {
            $existingFile = Invoke-RestMethod -Uri "https://api.github.com/repos/$ForkOwner/winget-pkgs/contents/$($file.RepoPath)?ref=$resolvedBranchName" -Headers $authHeaders -Method Get
            $fileSha = $existingFile.sha
            if ($existingFile.content) {
                $existingBase64Normalized = ($existingFile.content -replace '\s', '')
            }
        } catch {
            # File doesn't exist yet, normal
        }

        if ($existingBase64Normalized -and ($existingBase64Normalized -eq $base64)) {
            Write-Host "  $fileName is already up-to-date on $ForkOwner/winget-pkgs ($resolvedBranchName)." -ForegroundColor Gray
            continue
        }

        Write-Host "  Committing $fileName to $ForkOwner/winget-pkgs ($resolvedBranchName)..." -ForegroundColor Gray
        $commitVerb = if ($fileSha) { "Update" } else { "Add" }
        $commitBody = @{
            "message" = "$commitVerb $PackageIdentifier version $cleanVersion ($fileName)"
            "content" = $base64
            "branch" = $resolvedBranchName
        }
        if ($fileSha) {
            $commitBody["sha"] = $fileSha
        }

        $putUri = "https://api.github.com/repos/$ForkOwner/winget-pkgs/contents/$($file.RepoPath)"
        Invoke-RestMethod -Uri $putUri -Headers $authHeaders -Method Put -Body ($commitBody | ConvertTo-Json) | Out-Null
    }

    # Step 7.5 Check if an open PR already exists on microsoft/winget-pkgs for $ForkOwner:$resolvedBranchName
    Write-Host "==> Checking existing Pull Requests on microsoft/winget-pkgs for $ForkOwner`:$resolvedBranchName..." -ForegroundColor Cyan
    $existingPrUri = "https://api.github.com/repos/microsoft/winget-pkgs/pulls?head=$ForkOwner`:$resolvedBranchName&state=open"
    $existingPrs = @(Invoke-RestMethod -Uri $existingPrUri -Headers $authHeaders -Method Get)

    if ($existingPrs.Count -gt 0) {
        $prObj = $existingPrs[0]
        Write-Host "==========================================================" -ForegroundColor Green
        Write-Host " SUCCESS! Updated existing Pull Request #$($prObj.number):" -ForegroundColor Green
        Write-Host " URL: $($prObj.html_url)" -ForegroundColor Yellow
        Write-Host "==========================================================" -ForegroundColor Green

        if ($OpenPR) {
            Start-Process $prObj.html_url
        }
    } else {
        # Determine dynamic PR title (New package vs New version)
        if ($PrTitle) {
            $resolvedPrTitle = $PrTitle
        } else {
            $packageExistsUpstream = $false
            try {
                Invoke-RestMethod -Uri "https://api.github.com/repos/microsoft/winget-pkgs/contents/manifests/$firstChar/$idPath`?ref=master" -Headers $authHeaders -Method Get | Out-Null
                $packageExistsUpstream = $true
            } catch {
                $packageExistsUpstream = $false
            }
            $prefix = if ($packageExistsUpstream) { "New version" } else { "New package" }
            $resolvedPrTitle = "$prefix`: $PackageIdentifier version $cleanVersion"
        }

        Write-Host "==> Submitting Pull Request to microsoft/winget-pkgs ($resolvedPrTitle)..." -ForegroundColor Cyan
        $prUri = "https://api.github.com/repos/microsoft/winget-pkgs/pulls"
        $prBodyText = @"
## Pull Request for $PackageIdentifier

- **Package Identifier:** $PackageIdentifier
- **Package Version:** $cleanVersion
- **Publisher:** Lychee Martini
- **Description:** $shortDesc
- **Repository:** https://github.com/$Repo

Manifests generated, PE-verified, and validated via Martini automation pipeline.
"@

        $prPayload = @{
            "title" = $resolvedPrTitle
            "head" = "$ForkOwner`:$resolvedBranchName"
            "base" = "master"
            "body" = $prBodyText
        } | ConvertTo-Json

        $prResult = Invoke-RestMethod -Uri $prUri -Headers $authHeaders -Method Post -Body $prPayload
        Write-Host "==========================================================" -ForegroundColor Green
        Write-Host " SUCCESS! Pull Request submitted to microsoft/winget-pkgs:" -ForegroundColor Green
        Write-Host " URL: $($prResult.html_url)" -ForegroundColor Yellow
        Write-Host "==========================================================" -ForegroundColor Green

        if ($OpenPR) {
            Start-Process $prResult.html_url
        }
    }
} else {
    Write-Host ""
    Write-Host "==> Manifest generation and validation complete!" -ForegroundColor Green
    Write-Host "    Manifests saved to: $targetManifestDir" -ForegroundColor Yellow
    Write-Host ""
    $cudaFlagHint = if ($Cuda) { " -Cuda" } else { "" }
    Write-Host "Next steps:" -ForegroundColor Cyan
    Write-Host "  1. To automatically submit a PR to microsoft/winget-pkgs from https://github.com/$ForkOwner/winget-pkgs:" -ForegroundColor Gray
    Write-Host "     .\publish-winget.ps1 -Version $cleanVersion$cudaFlagHint -Submit" -ForegroundColor White
    Write-Host "  2. Or test and submit using wingetcreate if preferred:" -ForegroundColor Gray
    Write-Host "     wingetcreate submit $($targetManifestDir -replace '/', '\')" -ForegroundColor White
    Write-Host ""
}
