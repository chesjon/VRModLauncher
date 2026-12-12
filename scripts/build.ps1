<#
.SYNOPSIS
    Builds the VR Mod Launcher (Tauri + React) and stages distributable artifacts.

.DESCRIPTION
    Compiles the frontend and Rust/Tauri backend, generates Windows installers (NSIS/MSI)
    and a portable ZIP archive, and writes SHA-256 checksums to release-artifacts/.

.PARAMETER DebugBuild
    Build a debug binary instead of an optimized release build.

.PARAMETER NoBundle
    Compile the binary only without building NSIS/MSI installers.

.PARAMETER Bundles
    Optional comma-separated Tauri bundle targets (e.g. "nsis", "msi", "nsis,msi").
    Defaults to the targets configured in src-tauri/tauri.conf.json.

.PARAMETER Clean
    Remove dist/ and release-artifacts/ before building.

.PARAMETER OutputDir
    Directory where staged release artifacts are placed. Defaults to <repo>/release-artifacts.

.EXAMPLE
    .\scripts\build.ps1

.EXAMPLE
    .\scripts\build.ps1 -Clean -Bundles nsis
#>

[CmdletBinding()]
param(
    [switch]$DebugBuild,
    [switch]$NoBundle,
    [string]$Bundles = "",
    [switch]$Clean,
    [string]$OutputDir = "",
    [string]$Notes = "",
    [string]$SigningKeyPath = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    $OutputDir = Join-Path $RepoRoot "release-artifacts"
}

function Write-Step {
    param([string]$Message)
    Write-Host ""
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Assert-Command {
    param([string]$Name, [string]$InstallHint)
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        throw "Required tool '$Name' was not found on PATH. $InstallHint"
    }
}

function Get-ProjectVersions {
    $pkgPath = Join-Path $RepoRoot "package.json"
    $tauriPath = Join-Path (Join-Path $RepoRoot "src-tauri") "tauri.conf.json"
    $cargoPath = Join-Path (Join-Path $RepoRoot "src-tauri") "Cargo.toml"

    $pkgJson = Get-Content -Path $pkgPath -Raw | ConvertFrom-Json
    $tauriJson = Get-Content -Path $tauriPath -Raw | ConvertFrom-Json
    $cargoText = Get-Content -Path $cargoPath -Raw

    $cargoVersion = ""
    if ($cargoText -match '(?m)^version\s*=\s*"([^"]+)"') {
        $cargoVersion = $Matches[1]
    }

    return [PSCustomObject]@{
        PackageJson = $pkgJson.version
        TauriConf   = $tauriJson.version
        CargoToml   = $cargoVersion
        ProductName = $tauriJson.productName
    }
}

Push-Location $RepoRoot
try {
    # Ensure Rust toolchain (~/.cargo/bin) is on PATH even in shells that haven't refreshed PATH
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if ((Test-Path $cargoBin) -and ($env:PATH -notlike "*$cargoBin*")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }

    Write-Step "Checking build prerequisites"
    Assert-Command -Name "node" -InstallHint "Install Node.js LTS from https://nodejs.org/"
    Assert-Command -Name "npm" -InstallHint "Install Node.js LTS from https://nodejs.org/"
    Assert-Command -Name "cargo" -InstallHint "Install Rust via https://rustup.rs/"

    $versions = Get-ProjectVersions
    $version = $versions.TauriConf
    Write-Host "Product : $($versions.ProductName)"
    Write-Host "Version : $version"

    if (($versions.PackageJson -ne $version) -or ($versions.CargoToml -ne $version)) {
        Write-Warning ("Version mismatch detected: package.json={0}, tauri.conf.json={1}, Cargo.toml={2}" -f `
            $versions.PackageJson, $versions.TauriConf, $versions.CargoToml)
    }

    if ($Clean) {
        Write-Step "Cleaning previous build outputs"
        $distDir = Join-Path $RepoRoot "dist"
        if (Test-Path $distDir) {
            Remove-Item -Path $distDir -Recurse -Force
        }
        if (Test-Path $OutputDir) {
            Remove-Item -Path $OutputDir -Recurse -Force
        }
    }

    $nodeModules = Join-Path $RepoRoot "node_modules"
    if (-not (Test-Path $nodeModules)) {
        Write-Step "Installing npm dependencies"
        & npm ci
        if ($LASTEXITCODE -ne 0) {
            throw "npm ci failed with exit code $LASTEXITCODE"
        }
    }

    Write-Step "Building Tauri application"
    # Auto-load Tauri updater signing key if present so signed updater artifacts (.sig) are produced
    $defaultKeyPath = if (-not [string]::IsNullOrWhiteSpace($SigningKeyPath)) {
        $SigningKeyPath
    } else {
        Join-Path (Join-Path $env:USERPROFILE ".tauri") "vr-launcher.key"
    }
    if ([string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY) -and (Test-Path $defaultKeyPath)) {
        $env:TAURI_SIGNING_PRIVATE_KEY = (Get-Content -Path $defaultKeyPath -Raw).Trim()
        if ($null -eq $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD) {
            $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""
        }
        Write-Host "Signing : Loaded updater private key from $defaultKeyPath" -ForegroundColor DarkGray
    } elseif (-not [string]::IsNullOrWhiteSpace($env:TAURI_SIGNING_PRIVATE_KEY)) {
        Write-Host "Signing : Using TAURI_SIGNING_PRIVATE_KEY from environment" -ForegroundColor DarkGray
    } else {
        Write-Warning "No Tauri updater signing key found (checked TAURI_SIGNING_PRIVATE_KEY and $defaultKeyPath). Signed updater artifacts (.sig / latest.json) will not be generated."
    }

    $tauriArgs = @("run", "tauri", "--", "build")
    if ($DebugBuild) {
        $tauriArgs += "--debug"
    }
    if ($NoBundle) {
        $tauriArgs += "--no-bundle"
    } elseif (-not [string]::IsNullOrWhiteSpace($Bundles)) {
        $tauriArgs += "--bundles"
        $tauriArgs += $Bundles
    }

    Write-Host "Running: npm $($tauriArgs -join ' ')" -ForegroundColor DarkGray
    & npm @tauriArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Tauri build failed with exit code $LASTEXITCODE"
    }

    Write-Step "Staging release artifacts in $OutputDir"
    if (Test-Path $OutputDir) {
        Remove-Item -Path $OutputDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

    $profileDir = if ($DebugBuild) { "debug" } else { "release" }
    $targetProfilePath = Join-Path (Join-Path (Join-Path $RepoRoot "src-tauri") "target") $profileDir
    $stagedFiles = New-Object System.Collections.Generic.List[string]

    $nsisExeName = $null
    $nsisSigContent = $null

    # 1. Stage Windows installers (NSIS .exe, .exe.sig, and MSI .msi)
    if (-not $NoBundle) {
        $bundlePath = Join-Path $targetProfilePath "bundle"
        $nsisPath = Join-Path $bundlePath "nsis"
        $msiPath = Join-Path $bundlePath "msi"

        if (Test-Path $nsisPath) {
            Get-ChildItem -Path $nsisPath -Filter "*_${version}_*.exe" -File | ForEach-Object {
                $dest = Join-Path $OutputDir $_.Name
                Copy-Item -Path $_.FullName -Destination $dest -Force
                $stagedFiles.Add($dest)
                $nsisExeName = $_.Name

                $sigSource = "$($_.FullName).sig"
                if (Test-Path $sigSource) {
                    $sigDest = Join-Path $OutputDir "$($_.Name).sig"
                    Copy-Item -Path $sigSource -Destination $sigDest -Force
                    $stagedFiles.Add($sigDest)
                    $nsisSigContent = (Get-Content -Path $sigSource -Raw).Trim()
                }
            }
        }

        if (Test-Path $msiPath) {
            Get-ChildItem -Path $msiPath -Filter "*_${version}_*.msi" -File | ForEach-Object {
                $dest = Join-Path $OutputDir $_.Name
                Copy-Item -Path $_.FullName -Destination $dest -Force
                $stagedFiles.Add($dest)
            }
        }
    }

    # 2. Package portable ZIP containing the standalone executable
    $exePath = Join-Path $targetProfilePath "vr-launcher.exe"
    if (Test-Path $exePath) {
        $portableZipName = "VR-Launcher_v${version}_x64_portable.zip"
        $portableZipPath = Join-Path $OutputDir $portableZipName
        Compress-Archive -Path $exePath -DestinationPath $portableZipPath -CompressionLevel Optimal -Force
        $stagedFiles.Add($portableZipPath)
    } else {
        Write-Warning "Standalone executable not found at $exePath"
    }

    if ($stagedFiles.Count -eq 0) {
        throw "No build artifacts were found to stage in $targetProfilePath."
    }

    # 3. Generate SHA256SUMS.txt
    $checksumLines = New-Object System.Collections.Generic.List[string]
    foreach ($file in $stagedFiles) {
        $hash = (Get-FileHash -Path $file -Algorithm SHA256).Hash.ToLowerInvariant()
        $fileName = Split-Path -Path $file -Leaf
        $checksumLines.Add("$hash  $fileName")
    }
    $checksumPath = Join-Path $OutputDir "SHA256SUMS.txt"
    $utf8NoBom = New-Object System.Text.UTF8Encoding $false
    [System.IO.File]::WriteAllText($checksumPath, ($checksumLines -join "`n") + "`n", $utf8NoBom)
    $stagedFiles.Add($checksumPath)

    # 4. Generate Tauri updater manifest (latest.json) for GitHub Releases
    if ($nsisExeName -and $nsisSigContent) {
        $ghNormalizedAsset = $nsisExeName -replace ' ', '.'
        $downloadUrl = "https://github.com/chesjon/VRModLauncher/releases/download/v${version}/${ghNormalizedAsset}"
        $releaseNotes = if (-not [string]::IsNullOrWhiteSpace($Notes)) {
            $Notes
        } else {
            "VR Mod Launcher v${version}"
        }
        $latestManifest = [ordered]@{
            version   = $version
            notes     = $releaseNotes
            pub_date  = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
            platforms = [ordered]@{
                "windows-x86_64" = [ordered]@{
                    signature = $nsisSigContent
                    url       = $downloadUrl
                }
            }
        }
        $latestJsonPath = Join-Path $OutputDir "latest.json"
        $latestJsonText = ($latestManifest | ConvertTo-Json -Depth 4) + "`n"
        [System.IO.File]::WriteAllText($latestJsonPath, $latestJsonText, $utf8NoBom)
        $stagedFiles.Add($latestJsonPath)
    } elseif (-not $NoBundle) {
        Write-Warning "Skipping latest.json generation because NSIS installer or its .sig file was not found."
    }

    Write-Step "Build complete! Staged artifacts:"
    Get-ChildItem -Path $OutputDir -File | Sort-Object Name | ForEach-Object {
        $sizeMB = [Math]::Round($_.Length / 1MB, 2)
        Write-Host ("  {0,-48} {1,8} MB" -f $_.Name, $sizeMB) -ForegroundColor Green
    }
    Write-Host ""
    Write-Host "Output directory: $OutputDir" -ForegroundColor DarkGray
}
finally {
    Pop-Location
}
