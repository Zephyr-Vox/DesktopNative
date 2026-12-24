<#
.SYNOPSIS
    Stages ZephyrVox Windows release files and builds a Velopack installer, portable archive,
    full/delta nupkg packages, and update feed manifest.

.EXAMPLE
    .\scripts\package-win-velopack.ps1 -Version 0.0.1
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $false)]
    [string]$Version,

    [Parameter(Mandatory = $false)]
    [string]$BinaryPath = "target\release\ZephyrVox.exe",

    [Parameter(Mandatory = $false)]
    [string]$OutputDir = "dist\releases",

    [Parameter(Mandatory = $false)]
    [string]$StagingDir = "dist\staging",

    [Parameter(Mandatory = $false)]
    [string]$Channel = "win-x64",

    [Parameter(Mandatory = $false)]
    [string]$ReleaseNotesPath = "",

    [Parameter(Mandatory = $false)]
    [string]$SignTemplate = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $RepoRoot
try {
    if ([string]::IsNullOrWhiteSpace($Version)) {
        $cargoToml = Get-Content -Raw -Path "Cargo.toml"
        if ($cargoToml -match '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') {
            $Version = $Matches[1]
        } else {
            throw "Unable to resolve [workspace.package].version from Cargo.toml; pass -Version explicitly."
        }
    }

    if ($Version.StartsWith("v")) {
        $Version = $Version.Substring(1)
    }

    if (-not (Test-Path -Path $BinaryPath -PathType Leaf)) {
        throw "Release executable not found at '$BinaryPath'. Run 'cargo build --release --bin ZephyrVox' first."
    }

    $iconPath = Join-Path $RepoRoot "assets\icons\app.ico"
    if (-not (Test-Path -Path $iconPath -PathType Leaf)) {
        throw "Application icon not found at '$iconPath'."
    }

    if (-not (Get-Command "vpk" -ErrorAction SilentlyContinue)) {
        throw "Velopack CLI 'vpk' was not found on PATH. Install it with: dotnet tool install -g vpk"
    }

    if (Test-Path -Path $StagingDir) {
        Remove-Item -Path $StagingDir -Recurse -Force
    }
    $fontsStaging = Join-Path $StagingDir "resources\fonts"
    $audioStaging = Join-Path $StagingDir "resources\audio"
    $modelsStaging = Join-Path $StagingDir "resources\models"
    New-Item -ItemType Directory -Path $fontsStaging -Force | Out-Null
    New-Item -ItemType Directory -Path $audioStaging -Force | Out-Null
    New-Item -ItemType Directory -Path $modelsStaging -Force | Out-Null
    New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

    Copy-Item -Path $BinaryPath -Destination (Join-Path $StagingDir "ZephyrVox.exe") -Force

    $requiredFonts = @(
        "assets\fonts\MiSans-Medium.otf",
        "assets\fonts\MiSans-Bold.otf",
        "assets\fonts\MiSans-License.pdf"
    )
    foreach ($fontFile in $requiredFonts) {
        if (-not (Test-Path -Path $fontFile -PathType Leaf)) {
            throw "Required font resource missing: '$fontFile'."
        }
        Copy-Item -Path $fontFile -Destination $fontsStaging -Force
    }

    $audioFiles = @(Get-ChildItem -Path "assets\audio" -Filter "*.opus" -File)
    if ($audioFiles.Count -eq 0) {
        throw "No .opus audio cue files found under 'assets\audio'."
    }
    foreach ($audioFile in $audioFiles) {
        Copy-Item -Path $audioFile.FullName -Destination $audioStaging -Force
    }

    $requiredModels = @(
        "assets\models\gtcrn_v1.zvdenoise",
        "assets\models\dfnet3_ll_v1.zvdenoise"
    )
    foreach ($modelFile in $requiredModels) {
        if (-not (Test-Path -Path $modelFile -PathType Leaf)) {
            throw "Required neural denoiser model missing: '$modelFile'."
        }
        Copy-Item -Path $modelFile -Destination $modelsStaging -Force
    }

    $vpkArgs = @(
        "pack",
        "--packId", "ZephyrVoxApp",
        "--packTitle", "ZephyrVox",
        "--packAuthors", "ZephyrVox",
        "--packVersion", $Version,
        "--packDir", $StagingDir,
        "--mainExe", "ZephyrVox.exe",
        "--icon", $iconPath,
        "--channel", $Channel,
        "--outputDir", $OutputDir
    )

    if (-not [string]::IsNullOrWhiteSpace($ReleaseNotesPath) -and (Test-Path -Path $ReleaseNotesPath -PathType Leaf)) {
        $vpkArgs += @("--releaseNotes", $ReleaseNotesPath)
    }

    if (-not [string]::IsNullOrWhiteSpace($SignTemplate)) {
        $vpkArgs += @("--signTemplate", $SignTemplate)
    }

    Write-Host "Running: vpk $($vpkArgs -join ' ')"
    & vpk @vpkArgs
    if ($LASTEXITCODE -ne 0) {
        throw "vpk pack failed with exit code $LASTEXITCODE."
    }

    Write-Host "Velopack packaging succeeded for ZephyrVox v$Version ($Channel) -> $OutputDir"
} finally {
    Pop-Location
}
