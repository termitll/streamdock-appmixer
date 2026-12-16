[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$NoInstall,
    [switch]$RestartStreamDock,
    [string]$InstallDir = $(Join-Path $env:APPDATA "HotSpot\StreamDock\plugins")
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$pluginUuid = "com.custom.appmixer.sdPlugin"
$bundleDir = Join-Path $repoRoot "plugin\$pluginUuid"
$releaseExe = Join-Path $repoRoot "target\release\streamdock-appmixer.exe"
$stagedExe = Join-Path $bundleDir "streamdock-appmixer.exe"

Push-Location $repoRoot
try {
    if (-not $SkipTests) {
        Write-Host "[1/4] Running unit tests..." -ForegroundColor Cyan
        cargo test
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test failed with exit code $LASTEXITCODE"
        }
    } else {
        Write-Host "[1/4] Skipping unit tests (-SkipTests)" -ForegroundColor Yellow
    }

    Write-Host "[2/4] Building release binary..." -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    if (-not (Test-Path $releaseExe)) {
        throw "Expected release binary not found at $releaseExe"
    }

    Write-Host "[3/4] Staging $pluginUuid bundle..." -ForegroundColor Cyan
    Copy-Item -Force -Path $releaseExe -Destination $stagedExe
    Get-ChildItem -Path $bundleDir -Filter "*.log" -ErrorAction SilentlyContinue | Remove-Item -Force

    if ($NoInstall) {
        Write-Host "[4/4] Skipping installation (-NoInstall). Bundle ready at:" -ForegroundColor Yellow
        Write-Host "      $bundleDir" -ForegroundColor Green
        return
    }

    $streamDockExePath = $null
    $runningHostProcs = Get-Process -ErrorAction SilentlyContinue | Where-Object {
        $_.ProcessName -match "Stream\s*Dock"
    }
    $runningPluginProcs = Get-Process -Name "streamdock-appmixer" -ErrorAction SilentlyContinue

    if ($RestartStreamDock) {
        foreach ($proc in $runningHostProcs) {
            if (-not $streamDockExePath -and $proc.Path) {
                $streamDockExePath = $proc.Path
            }
            Write-Host "      Stopping $($proc.ProcessName) (PID $($proc.Id))..." -ForegroundColor Yellow
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        }
        foreach ($proc in $runningPluginProcs) {
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        }
        Start-Sleep -Milliseconds 800
    } elseif ($runningPluginProcs) {
        throw "streamdock-appmixer.exe is currently running (launched by Stream Dock). Close Stream Dock first or re-run with -RestartStreamDock."
    }

    Write-Host "[4/4] Installing plugin to $InstallDir..." -ForegroundColor Cyan
    $targetPluginDir = Join-Path $InstallDir $pluginUuid
    New-Item -ItemType Directory -Force -Path $targetPluginDir | Out-Null

    Copy-Item -Force -Path (Join-Path $bundleDir "manifest.json") -Destination (Join-Path $targetPluginDir "manifest.json")
    Copy-Item -Force -Path $stagedExe -Destination (Join-Path $targetPluginDir "streamdock-appmixer.exe")
    Copy-Item -Recurse -Force -Path (Join-Path $bundleDir "assets") -Destination $targetPluginDir
    Copy-Item -Recurse -Force -Path (Join-Path $bundleDir "pi") -Destination $targetPluginDir

    Write-Host "Installed successfully to: $targetPluginDir" -ForegroundColor Green

    if ($RestartStreamDock -and $streamDockExePath -and (Test-Path $streamDockExePath)) {
        Write-Host "Relaunching Stream Dock: $streamDockExePath" -ForegroundColor Cyan
        Start-Process -FilePath $streamDockExePath
    } elseif (-not $RestartStreamDock) {
        Write-Host "Restart Stream Dock (via system tray) if it was closed or needs to reload manifest changes." -ForegroundColor DarkGray
    }
}
finally {
    Pop-Location
}
