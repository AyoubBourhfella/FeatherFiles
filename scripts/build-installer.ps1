# Builds rustyfiles and packs a Velopack Windows installer (Setup.exe) and portable zip.
# Mirrors .github/workflows/release.yml (x64) without altering Cargo.lock or .github/workflows/.
param(
    [string]$Version,
    [ValidateSet("release", "fast")]
    [string]$BuildProfile = "release",
    [switch]$SkipBuild,
    [string]$OutDir
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path $PSScriptRoot -Parent

if (-not $Version) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $repoRoot "Cargo.toml") -Raw
    if ($cargoToml -match '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not determine workspace version from Cargo.toml"
    }
}

if (-not $OutDir) {
    $OutDir = Join-Path $repoRoot "target\installer\Releases"
}

$binDir = Join-Path $repoRoot "target\$BuildProfile"
$stageRoot = Join-Path $repoRoot "target\installer"
$publishDir = Join-Path $stageRoot "publish"
$launcherDir = Join-Path $stageRoot "launcher"

if (-not $SkipBuild) {
    Push-Location $repoRoot
    try {
        if ($BuildProfile -eq "release") {
            & cargo build --release -p rf-app -p rf-dialog -p rf-shellguard -p rf-elevate -p rf-launcher
        } else {
            & cargo build --profile fast -p rf-app -p rf-dialog -p rf-shellguard -p rf-elevate -p rf-launcher
        }
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$vpkCmd = Get-Command vpk -ErrorAction SilentlyContinue
$vpk = if ($vpkCmd) { $vpkCmd.Source } else { Join-Path $env:USERPROFILE ".dotnet\tools\vpk.exe" }
if (-not (Test-Path -LiteralPath $vpk)) {
    Write-Host "Installing Velopack CLI (vpk 1.2.161)..."
    & dotnet tool install -g vpk --version 1.2.161
    if ($LASTEXITCODE -ne 0) {
        throw "dotnet tool install -g vpk --version 1.2.161 failed with exit code $LASTEXITCODE"
    }
    $vpkCmd = Get-Command vpk -ErrorAction SilentlyContinue
    $vpk = if ($vpkCmd) { $vpkCmd.Source } else { Join-Path $env:USERPROFILE ".dotnet\tools\vpk.exe" }
    if (-not (Test-Path -LiteralPath $vpk)) {
        throw "vpk executable was not found after installation"
    }
}

$programFiles = @(
    "rustyfiles.exe",
    "directlook.exe",
    "rustyfiles-shellguard.exe",
    "rustyfiles-elevated.exe",
    "rustyfiles_dialog.dll"
)
foreach ($name in ($programFiles + @("rustyfiles-launcher.exe"))) {
    $src = Join-Path $binDir $name
    if (-not (Test-Path -LiteralPath $src)) {
        throw "Missing build artifact: $src"
    }
}

if (Test-Path -LiteralPath $publishDir) { Remove-Item -LiteralPath $publishDir -Recurse -Force }
if (Test-Path -LiteralPath $launcherDir) { Remove-Item -LiteralPath $launcherDir -Recurse -Force }
if (Test-Path -LiteralPath $OutDir) { Remove-Item -LiteralPath $OutDir -Recurse -Force }

New-Item -ItemType Directory -Path $publishDir -Force | Out-Null
New-Item -ItemType Directory -Path $launcherDir -Force | Out-Null
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

foreach ($name in $programFiles) {
    Copy-Item -LiteralPath (Join-Path $binDir $name) -Destination $publishDir -Force
}
Copy-Item -LiteralPath (Join-Path $repoRoot "LICENSE") -Destination $publishDir -Force
Copy-Item -LiteralPath (Join-Path $binDir "rustyfiles-launcher.exe") -Destination $launcherDir -Force

$launcherExe = Join-Path $launcherDir "rustyfiles-launcher.exe"
$signScript = Join-Path $repoRoot "scripts\vpk-sign.ps1"
$iconPath = Join-Path $repoRoot "crates\rf-app\assets\featherfiles.ico"
$splashPath = Join-Path $repoRoot "crates\rf-app\assets\splash.gif"
$packAuthors = "Ayoub Bourhfella"

$signArg1 = if ($signScript -match '\s') { "`"$signScript`"" } else { $signScript }
$signArg2 = if ($launcherExe -match '\s') { "`"$launcherExe`"" } else { $launcherExe }
$signTemplate = "powershell -NoProfile -ExecutionPolicy Bypass -File $signArg1 $signArg2 {{file}}"

Push-Location $repoRoot
try {
    & $vpk pack `
        -u featherfiles `
        -v $Version `
        -o $OutDir `
        -p $publishDir `
        -e rustyfiles.exe `
        --packTitle FeatherFiles `
        --packAuthors $packAuthors `
        -i $iconPath `
        -s $splashPath `
        --splashProgressColor "#38bdf8" `
        --signParallel 1 `
        --signTemplate $signTemplate
    if ($LASTEXITCODE -ne 0) {
        throw "vpk pack failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

$portableZip = Join-Path $OutDir "featherfiles-win-Portable.zip"
if (-not (Test-Path -LiteralPath $portableZip)) {
    throw "Expected portable zip not found: $portableZip"
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$tmp = [System.IO.Path]::GetTempFileName()
try {
    $zip = [System.IO.Compression.ZipFile]::OpenRead($portableZip)
    try {
        $entry = $zip.Entries | Where-Object { $_.FullName -eq "FeatherFiles.exe" } | Select-Object -First 1
        if (-not $entry) {
            throw "$portableZip does not contain root FeatherFiles.exe"
        }
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $tmp, $true)
    } finally {
        $zip.Dispose()
    }
    $zipHash = (Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash
    $launcherHash = (Get-FileHash -LiteralPath $launcherExe -Algorithm SHA256).Hash
    if ($zipHash -ne $launcherHash) {
        throw "$portableZip`: root FeatherFiles.exe does not match rustyfiles-launcher.exe ($zipHash != $launcherHash)"
    }
    Write-Host "${portableZip}: root FeatherFiles.exe matches rustyfiles-launcher.exe ($launcherHash)"
} finally {
    Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
}

Write-Host ""
Write-Host "Installer packages created in $OutDir`:"
Get-ChildItem -LiteralPath $OutDir -File | Sort-Object Name | ForEach-Object {
    Write-Host ("  {0} ({1:N0} bytes)" -f $_.FullName, $_.Length)
}
