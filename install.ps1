$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$repoUrl = "https://github.com/c0zyblaster1/pokefact"
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"

function Refresh-SessionPath {
    $machinePath = [Environment]::GetEnvironmentVariable("Path", "Machine")
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $raw = (@($machinePath, $userPath, $cargoBin) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }) -join ";"
    $unique = $raw.Split(";") | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" } | Select-Object -Unique
    $env:Path = $unique -join ";"
}

function Test-BuildToolchain {
    if (Get-Command rustup -ErrorAction SilentlyContinue) {
        $tc = (& rustup show active-toolchain 2>$null) -join " "
        if ($tc -match "gnu" -and (Get-Command gcc -ErrorAction SilentlyContinue)) { return $true }
    }
    $pf86 = ${env:ProgramFiles(x86)}
    if (-not [string]::IsNullOrWhiteSpace($pf86)) {
        $vswhere = Join-Path $pf86 "Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path $vswhere) {
            $x64 = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
            if (-not [string]::IsNullOrWhiteSpace($x64)) { return $true }
            $arm = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.ARM64 -property installationPath 2>$null
            if (-not [string]::IsNullOrWhiteSpace($arm)) { return $true }
        }
    }
    if (Get-Command link.exe -ErrorAction SilentlyContinue) { return $true }
    return $false
}

Write-Host "==> Installing pokefact for Windows..." -ForegroundColor Cyan
Refresh-SessionPath

if (-not (Test-BuildToolchain)) {
    Write-Host "==> C++ Build Tools (link.exe) not found. Installing..." -ForegroundColor Yellow
    $vcArgs = "--quiet --wait --norestart --nocache --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        winget install --id Microsoft.VisualStudio.2022.BuildTools --exact --source winget --accept-package-agreements --accept-source-agreements --override $vcArgs
        Refresh-SessionPath
    }
    if (-not (Test-BuildToolchain)) {
        $vsInstaller = Join-Path $env:TEMP "vs_buildtools.exe"
        Invoke-WebRequest -Uri "https://aka.ms/vs/17/release/vs_buildtools.exe" -OutFile $vsInstaller -UseBasicParsing
        $proc = Start-Process -FilePath $vsInstaller -ArgumentList $vcArgs -Wait -PassThru
        Remove-Item $vsInstaller -Force -ErrorAction SilentlyContinue
        if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
            throw "Visual Studio Build Tools install failed with exit code $($proc.ExitCode)."
        }
        Refresh-SessionPath
    }
    if (-not (Test-BuildToolchain)) {
        throw "C++ Build Tools could not be verified. Restart Windows if prompted or install 'Desktop development with C++' in Visual Studio Installer, then re-run."
    }
}

$cargoExe = Join-Path $cargoBin "cargo.exe"
if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -and -not (Test-Path $cargoExe)) {
    Write-Host "==> Rust (cargo) not found. Installing rustup..." -ForegroundColor Yellow
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64" } else { "x86_64" }
    $rustupInit = Join-Path $env:TEMP "rustup-init.exe"
    Invoke-WebRequest -Uri "https://win.rustup.rs/$arch" -OutFile $rustupInit -UseBasicParsing
    $proc = Start-Process -FilePath $rustupInit -ArgumentList @("-y", "--default-toolchain", "stable", "--profile", "minimal") -Wait -PassThru -NoNewWindow
    Remove-Item $rustupInit -Force -ErrorAction SilentlyContinue
    if ($proc.ExitCode -ne 0) {
        throw "rustup installation failed with exit code $($proc.ExitCode)."
    }
    Refresh-SessionPath
}

if (-not (Test-Path $cargoExe)) {
    $cmd = Get-Command cargo -ErrorAction SilentlyContinue
    if ($cmd) { $cargoExe = $cmd.Source } else { throw "cargo.exe not found after installation. Open a new terminal and re-run." }
}

$userPathNow = [Environment]::GetEnvironmentVariable("Path", "User")
$trimmedUserPath = if ([string]::IsNullOrWhiteSpace($userPathNow)) { "" } else { $userPathNow.TrimEnd(";") }
if ($trimmedUserPath -eq "") {
    [Environment]::SetEnvironmentVariable("Path", $cargoBin, "User")
} elseif (($trimmedUserPath -split ";") -notcontains $cargoBin) {
    [Environment]::SetEnvironmentVariable("Path", "$trimmedUserPath;$cargoBin", "User")
}
Refresh-SessionPath

Write-Host "==> Building pokefact from GitHub (first build takes 1-3 minutes)..." -ForegroundColor Cyan
& $cargoExe install --force --git $repoUrl
if ($LASTEXITCODE -ne 0) {
    throw "cargo install failed with exit code $LASTEXITCODE."
}

$pokefactExe = Join-Path $cargoBin "pokefact.exe"
if (-not (Test-Path $pokefactExe)) {
    throw "Build finished, but $pokefactExe was not found."
}

Write-Host "==> pokefact installed successfully!" -ForegroundColor Green
Write-Host "Try: pokefact -p gengar -a  |  pokefact charizard-mega-x --vs charizard-mega-y --animate  |  pokefact --battle mewtwo-mega-x" -ForegroundColor Yellow
