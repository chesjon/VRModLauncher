<#
.SYNOPSIS
    Builds the VR Mod Launcher and publishes a GitHub Release.

.DESCRIPTION
    Optionally bumps the version across package.json, src-tauri/tauri.conf.json, and
    src-tauri/Cargo.toml, runs scripts/build.ps1, creates/pushes the git tag v<version>,
    and uploads all staged artifacts to the GitHub Releases page via the GitHub CLI (gh).

.PARAMETER Version
    Target semantic version (e.g. "0.2.0" or "v0.2.0"). If omitted, uses the current
    version from src-tauri/tauri.conf.json.

.PARAMETER Notes
    Inline release notes text. If omitted (and -NotesFile is not set), GitHub will
    auto-generate release notes from commits since the previous tag.

.PARAMETER NotesFile
    Path to a Markdown file to use as the release notes body.

.PARAMETER Draft
    Create the GitHub release as a draft.

.PARAMETER Prerelease
    Mark the GitHub release as a pre-release.

.PARAMETER SkipBuild
    Skip running scripts/build.ps1 and upload existing artifacts from release-artifacts/.

.PARAMETER AllowDirty
    Allow releasing when the git working tree has uncommitted changes.

.PARAMETER Overwrite
    If the tag or GitHub release already exists, update the tag and overwrite existing
    release assets (--clobber) instead of failing.

.PARAMETER DryRun
    Validate everything and print the git/gh actions that would be performed without
    modifying version files, pushing tags, or creating a GitHub release.

.EXAMPLE
    .\scripts\release.ps1

.EXAMPLE
    .\scripts\release.ps1 -Version 0.2.0 -Notes "Added automatic profile updates"

.EXAMPLE
    .\scripts\release.ps1 -Version 0.2.0-beta.1 -Prerelease -Draft

.EXAMPLE
    .\scripts\release.ps1 -DryRun -SkipBuild
#>

[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Notes = "",
    [string]$NotesFile = "",
    [switch]$Draft,
    [switch]$Prerelease,
    [switch]$SkipBuild,
    [switch]$AllowDirty,
    [switch]$Overwrite,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$BuildScript = Join-Path $PSScriptRoot "build.ps1"
$ArtifactsDir = Join-Path $RepoRoot "release-artifacts"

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

function Invoke-NativeQuiet {
    param([string]$Command, [string[]]$Arguments)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $output = & $Command @Arguments 2>&1
        $code = $LASTEXITCODE
        return [PSCustomObject]@{
            ExitCode = $code
            Output   = ($output -join "`n")
        }
    }
    finally {
        $ErrorActionPreference = $prev
    }
}

function Update-ProjectVersion {
    param([string]$NewVersion)

    $utf8NoBom = New-Object System.Text.UTF8Encoding $false

    # 1. package.json
    $pkgPath = Join-Path $RepoRoot "package.json"
    $pkgText = Get-Content -Path $pkgPath -Raw
    $pkgUpdated = [regex]::Replace($pkgText, '("version"\s*:\s*")[^"]+(")', "`${1}$NewVersion`${2}", 1)
    [System.IO.File]::WriteAllText($pkgPath, $pkgUpdated, $utf8NoBom)

    # 2. src-tauri/tauri.conf.json
    $tauriPath = Join-Path (Join-Path $RepoRoot "src-tauri") "tauri.conf.json"
    $tauriText = Get-Content -Path $tauriPath -Raw
    $tauriUpdated = [regex]::Replace($tauriText, '("version"\s*:\s*")[^"]+(")', "`${1}$NewVersion`${2}", 1)
    [System.IO.File]::WriteAllText($tauriPath, $tauriUpdated, $utf8NoBom)

    # 3. src-tauri/Cargo.toml (first version field under [package])
    $cargoPath = Join-Path (Join-Path $RepoRoot "src-tauri") "Cargo.toml"
    $cargoText = Get-Content -Path $cargoPath -Raw
    $cargoUpdated = [regex]::Replace($cargoText, '(?m)^(version\s*=\s*")[^"]+(")', "`${1}$NewVersion`${2}", 1)
    [System.IO.File]::WriteAllText($cargoPath, $cargoUpdated, $utf8NoBom)
}

Push-Location $RepoRoot
try {
    Write-Step "Checking release prerequisites"
    Assert-Command -Name "git" -InstallHint "Install Git from https://git-scm.com/"
    Assert-Command -Name "gh" -InstallHint "Install GitHub CLI from https://cli.github.com/"

    $ghAuth = Invoke-NativeQuiet -Command "gh" -Arguments @("auth", "status")
    if ($ghAuth.ExitCode -ne 0) {
        throw "GitHub CLI is not authenticated. Run 'gh auth login' first.`n$($ghAuth.Output)"
    }

    if (-not [string]::IsNullOrWhiteSpace($NotesFile) -and -not (Test-Path $NotesFile)) {
        throw "Notes file not found: $NotesFile"
    }

    # Check git working tree status
    $gitStatus = (& git status --porcelain)
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to inspect git status."
    }
    if (-not [string]::IsNullOrWhiteSpace(($gitStatus -join "")) -and -not $AllowDirty -and -not $DryRun) {
        throw "Working tree has uncommitted changes. Commit or stash them first, or re-run with -AllowDirty."
    }

    # Determine current and target versions
    $tauriConfPath = Join-Path (Join-Path $RepoRoot "src-tauri") "tauri.conf.json"
    $currentVersion = (Get-Content -Path $tauriConfPath -Raw | ConvertFrom-Json).version

    if ([string]::IsNullOrWhiteSpace($Version)) {
        $targetVersion = $currentVersion
    } else {
        $targetVersion = $Version.TrimStart("v", "V")
        if ($targetVersion -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z\.-]+)?$') {
            throw "Invalid semantic version '$Version'. Expected format like 0.2.0 or 0.2.0-beta.1."
        }
    }

    $tag = "v$targetVersion"
    $releaseTitle = "VR Mod Launcher $tag"
    $branch = (& git rev-parse --abbrev-ref HEAD).Trim()

    Write-Host "Branch  : $branch"
    Write-Host "Version : $targetVersion (current: $currentVersion)"
    Write-Host "Tag     : $tag"
    if ($DryRun) {
        Write-Host "Mode    : DRY RUN (no version edits, pushes, or GitHub release changes will be made)" -ForegroundColor Yellow
    }

    # Bump version files if requested
    $versionBumped = ($targetVersion -ne $currentVersion)
    if ($versionBumped) {
        if ($DryRun) {
            Write-Step "[DryRun] Would bump version from $currentVersion to $targetVersion in package.json, src-tauri/tauri.conf.json, and src-tauri/Cargo.toml"
        } else {
            Write-Step "Bumping version to $targetVersion"
            Update-ProjectVersion -NewVersion $targetVersion
        }
    }

    # Build launcher artifacts
    if ($SkipBuild) {
        Write-Step "Skipping build (-SkipBuild); using existing artifacts in $ArtifactsDir"
    } else {
        Write-Step "Running build script"
        $buildNotes = ""
        if (-not [string]::IsNullOrWhiteSpace($NotesFile)) {
            $buildNotes = (Get-Content -Path $NotesFile -Raw).Trim()
        } elseif (-not [string]::IsNullOrWhiteSpace($Notes)) {
            $buildNotes = $Notes
        }
        if (-not [string]::IsNullOrWhiteSpace($buildNotes)) {
            & $BuildScript -Clean -OutputDir $ArtifactsDir -Notes $buildNotes
        } else {
            & $BuildScript -Clean -OutputDir $ArtifactsDir
        }
        if ($LASTEXITCODE -ne 0) {
            throw "Build script failed with exit code $LASTEXITCODE"
        }
    }

    # Verify staged artifacts exist
    if (-not (Test-Path $ArtifactsDir)) {
        throw "Artifacts directory '$ArtifactsDir' does not exist. Run scripts/build.ps1 first or omit -SkipBuild."
    }
    $artifactFiles = @(Get-ChildItem -Path $ArtifactsDir -File | Sort-Object Name)
    if ($artifactFiles.Count -eq 0) {
        throw "No artifact files found in '$ArtifactsDir'."
    }

    Write-Step "Artifacts queued for release ($($artifactFiles.Count) files)"
    foreach ($file in $artifactFiles) {
        $sizeMB = [Math]::Round($file.Length / 1MB, 2)
        Write-Host ("  {0,-48} {1,8} MB" -f $file.Name, $sizeMB)
    }

    # Commit version bump (and updated Cargo.lock if changed by build)
    if ($versionBumped) {
        if ($DryRun) {
            Write-Step "[DryRun] Would commit version bump: 'Release $tag'"
        } else {
            Write-Step "Committing version bump"
            & git add "package.json" "src-tauri/tauri.conf.json" "src-tauri/Cargo.toml" "src-tauri/Cargo.lock"
            if ($LASTEXITCODE -ne 0) {
                throw "git add failed."
            }
            & git commit -m "Release $tag"
            if ($LASTEXITCODE -ne 0) {
                throw "git commit failed."
            }
        }
    }

    # Create or update git tag
    $headSha = (& git rev-parse HEAD).Trim()
    $existingTagCheck = Invoke-NativeQuiet -Command "git" -Arguments @("rev-parse", "-q", "--verify", "refs/tags/$tag")
    $tagExists = ($existingTagCheck.ExitCode -eq 0)

    if ($tagExists) {
        $tagSha = (& git rev-list -n 1 $tag).Trim()
        if ($tagSha -ne $headSha) {
            if (-not $Overwrite) {
                throw "Git tag '$tag' already exists at commit $tagSha (HEAD is $headSha). Bump -Version or pass -Overwrite to move the tag."
            }
            if ($DryRun) {
                Write-Step "[DryRun] Would move existing tag '$tag' to HEAD ($headSha)"
            } else {
                Write-Step "Updating existing tag '$tag' to HEAD"
                & git tag -f -a $tag -m $releaseTitle
                if ($LASTEXITCODE -ne 0) { throw "Failed to update tag $tag" }
            }
        } else {
            Write-Host "Tag '$tag' already points to HEAD ($headSha)." -ForegroundColor DarkGray
        }
    } else {
        if ($DryRun) {
            Write-Step "[DryRun] Would create annotated git tag '$tag' at HEAD ($headSha)"
        } else {
            Write-Step "Creating git tag '$tag'"
            & git tag -a $tag -m $releaseTitle
            if ($LASTEXITCODE -ne 0) { throw "Failed to create tag $tag" }
        }
    }

    # Push branch and tag to origin
    if ($DryRun) {
        Write-Step "[DryRun] Would push branch '$branch' and tag '$tag' to origin"
    } else {
        Write-Step "Pushing branch '$branch' and tag '$tag' to origin"
        & git push origin $branch
        if ($LASTEXITCODE -ne 0) { throw "Failed to push branch $branch to origin" }

        if ($Overwrite) {
            & git push origin "refs/tags/$tag" --force
        } else {
            & git push origin "refs/tags/$tag"
        }
        if ($LASTEXITCODE -ne 0) { throw "Failed to push tag $tag to origin" }
    }

    # Create or update GitHub Release
    $releaseCheck = Invoke-NativeQuiet -Command "gh" -Arguments @("release", "view", $tag)
    $releaseExists = ($releaseCheck.ExitCode -eq 0)
    $assetPaths = @($artifactFiles | ForEach-Object { $_.FullName })

    if ($releaseExists) {
        if (-not $Overwrite) {
            throw "GitHub release '$tag' already exists. Pass -Overwrite to replace its assets, or specify a new -Version."
        }

        if ($DryRun) {
            Write-Step "[DryRun] Would upload/overwrite $($assetPaths.Count) assets on existing GitHub release '$tag'"
        } else {
            Write-Step "Uploading assets to existing GitHub release '$tag' (--clobber)"
            & gh release upload $tag @assetPaths --clobber
            if ($LASTEXITCODE -ne 0) { throw "gh release upload failed with exit code $LASTEXITCODE" }
        }
    } else {
        $ghArgs = @("release", "create", $tag) + $assetPaths + @("--title", $releaseTitle)

        if (-not [string]::IsNullOrWhiteSpace($NotesFile)) {
            $ghArgs += @("--notes-file", $NotesFile)
        } elseif (-not [string]::IsNullOrWhiteSpace($Notes)) {
            $ghArgs += @("--notes", $Notes)
        } else {
            $ghArgs += "--generate-notes"
        }

        if ($Draft) {
            $ghArgs += "--draft"
        }
        if ($Prerelease) {
            $ghArgs += "--prerelease"
        }

        if ($DryRun) {
            Write-Step "[DryRun] Would run:"
            Write-Host "  gh $($ghArgs -join ' ')" -ForegroundColor Yellow
        } else {
            Write-Step "Creating GitHub release '$tag' and uploading artifacts"
            & gh @ghArgs
            if ($LASTEXITCODE -ne 0) { throw "gh release create failed with exit code $LASTEXITCODE" }
        }
    }

    if (-not $DryRun) {
        $releaseUrl = (& gh release view $tag --json url -q ".url").Trim()
        Write-Step "Release published successfully!"
        Write-Host "URL: $releaseUrl" -ForegroundColor Green
    } else {
        Write-Step "Dry run complete. No changes were pushed."
    }
}
finally {
    Pop-Location
}
