$ErrorActionPreference = "Stop"

try {
    [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
    $null = cmd /c chcp 65001 2>$null
} catch {}

try {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class PokeVt {
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr GetStdHandle(int nStdHandle);
    [DllImport("kernel32.dll")]
    public static extern bool GetConsoleMode(IntPtr hConsoleHandle, out uint lpMode);
    [DllImport("kernel32.dll")]
    public static extern bool SetConsoleMode(IntPtr hConsoleHandle, uint dwMode);
    public static void Enable() {
        IntPtr h = GetStdHandle(-11);
        uint m;
        if (GetConsoleMode(h, out m)) SetConsoleMode(h, m | 0x0004);
    }
}
"@ -ErrorAction SilentlyContinue
    [PokeVt]::Enable()
} catch {}

$ESC    = [string][char]27
$RST    = "${ESC}[0m"
$BOLD   = "${ESC}[1m"
$DIM    = "${ESC}[2m"
$B_TOP  = [string][char]0x2580
$B_BOT  = [string][char]0x2584
$B_FULL = [string][char]0x2588
$B_SHD  = [string][char]0x2591
$TL     = [string][char]0x256D
$TR     = [string][char]0x256E
$BL     = [string][char]0x2570
$BR     = [string][char]0x256F
$HZ     = [string][char]0x2500
$VT     = [string][char]0x2502
$ML     = [string][char]0x251C
$MR     = [string][char]0x2524
$STAR   = [string][char]0x2605
$SPARK  = [string][char]0x2726
$TRI    = [string][char]0x25B8
$DOT    = [string][char]0x25CF

function Fg([int[]]$c) { return "${ESC}[38;2;$($c[0]);$($c[1]);$($c[2])m" }
function Bg([int[]]$c) { return "${ESC}[48;2;$($c[0]);$($c[1]);$($c[2])m" }

function Pad-Right([string]$s, [int]$w) {
    if ($null -eq $s) { $s = "" }
    if ($s.Length -ge $w) { return $s.Substring(0, $w) }
    return $s + (" " * ($w - $s.Length))
}

function Center-Str([string]$s, [int]$w) {
    if ($null -eq $s) { $s = "" }
    if ($s.Length -ge $w) { return $s.Substring(0, $w) }
    $lp = [int][Math]::Floor(($w - $s.Length) / 2)
    return (" " * $lp) + $s + (" " * ($w - $s.Length - $lp))
}

function Get-TermSize {
    try {
        $tw = $Host.UI.RawUI.WindowSize.Width
        $th = $Host.UI.RawUI.WindowSize.Height
        if ($tw -gt 0 -and $th -gt 0) { return @([Math]::Max(40, $tw), [Math]::Max(18, $th)) }
    } catch {}
    return @(96, 30)
}

$BallGrid = @(
    "....KKKKKK....",
    "..KKHHTTTTKK..",
    ".KAAHTTTTTAAK.",
    ".KAAHTTTTTAAK.",
    "KTTTTTTTTTTTTK",
    "KTTTTKKKKTTTTK",
    "KKKKKKBBKKKKKK",
    "KKKKKKBBKKKKKK",
    "KWWWWKKKKWWWWK",
    "KWWWWWWWWWWWSK",
    ".KWWWWWWWWSSK.",
    ".KWWWWWSSSSSK.",
    "..KKSSSSSSKK..",
    "....KKKKKK...."
)

function Get-StagePalette([int]$stage, [int]$frame) {
    $glow = ($frame -eq 1 -or $frame -eq 3)
    $flash = ($frame -eq 5)
    switch ($stage) {
        0 {
            $b = if ($flash) { @(255, 255, 255) } elseif ($glow) { @(255, 85, 105) } else { @(235, 240, 250) }
            return @{
                Name = "POKE BALL"
                T = @(235, 55, 55); H = @(255, 145, 145); A = @(235, 55, 55)
                B = $b; Accent = @(255, 95, 95); Sub = @(255, 190, 120)
            }
        }
        1 {
            $b = if ($flash) { @(255, 255, 255) } elseif ($glow) { @(90, 225, 255) } else { @(235, 240, 250) }
            return @{
                Name = "GREAT BALL"
                T = @(45, 130, 250); H = @(135, 200, 255); A = @(240, 60, 75)
                B = $b; Accent = @(80, 205, 255); Sub = @(255, 110, 125)
            }
        }
        2 {
            $b = if ($flash) { @(255, 255, 255) } elseif ($glow) { @(255, 220, 60) } else { @(235, 240, 250) }
            return @{
                Name = "ULTRA BALL"
                T = @(48, 52, 70); H = @(105, 115, 140); A = @(255, 215, 50)
                B = $b; Accent = @(255, 215, 70); Sub = @(145, 225, 255)
            }
        }
        default {
            $b = if ($flash) { @(255, 255, 255) } elseif ($glow) { @(255, 120, 235) } else { @(240, 230, 255) }
            return @{
                Name = "MASTER BALL"
                T = @(150, 75, 235); H = @(210, 155, 255); A = @(245, 85, 185)
                B = $b; Accent = @(205, 120, 255); Sub = @(255, 215, 85)
            }
        }
    }
}

function Pixel-Color([char]$ch, $pal) {
    switch ($ch) {
        'K' { return @(22, 24, 34) }
        'T' { return $pal.T }
        'H' { return $pal.H }
        'A' { return $pal.A }
        'W' { return @(244, 246, 252) }
        'S' { return @(192, 202, 218) }
        'B' { return $pal.B }
        default { return $null }
    }
}

function Render-BallLines([int]$stage, [int]$frame, [int]$cw) {
    $pal = Get-StagePalette $stage $frame
    $wobbles = @(-2, -1, 0, 1, 2, 1, 0, -1)
    $wob = $wobbles[$frame % $wobbles.Length]
    $regW = 24
    $outerL = [int][Math]::Floor(([Math]::Max(0, $cw - $regW)) / 2)
    $outerR = [Math]::Max(0, $cw - $regW - $outerL)
    $lm = 5 + $wob
    $rm = 5 - $wob

    $spCol1 = Fg @(255, 220, 80)
    $spCol2 = Fg $pal.Accent
    $lines = @()

    for ($row = 0; $row -lt 7; $row++) {
        $yTop = $row * 2
        $yBot = $yTop + 1
        $sb = New-Object System.Text.StringBuilder
        for ($x = 0; $x -lt 14; $x++) {
            $tc = Pixel-Color $BallGrid[$yTop][$x] $pal
            $bc = Pixel-Color $BallGrid[$yBot][$x] $pal
            if ($null -eq $tc -and $null -eq $bc) {
                $null = $sb.Append(" ")
            } elseif ($null -ne $tc -and $null -eq $bc) {
                $null = $sb.Append((Fg $tc) + $B_TOP + $RST)
            } elseif ($null -eq $tc -and $null -ne $bc) {
                $null = $sb.Append((Fg $bc) + $B_BOT + $RST)
            } else {
                $null = $sb.Append((Fg $tc) + (Bg $bc) + $B_TOP + $RST)
            }
        }

        $leftPart = " " * $lm
        if (($frame -eq 1 -or $frame -eq 5) -and $row -eq 1) {
            $leftPart = " " + $spCol1 + $STAR + $RST + (" " * ($lm - 2))
        } elseif (($frame -eq 2 -or $frame -eq 6) -and $row -eq 4) {
            $leftPart = " " + $spCol2 + $SPARK + $RST + (" " * ($lm - 2))
        }

        $rightPart = " " * $rm
        if (($frame -eq 3 -or $frame -eq 5) -and $row -eq 1) {
            $rightPart = (" " * ($rm - 2)) + $spCol1 + $STAR + $RST + " "
        } elseif (($frame -eq 4 -or $frame -eq 7) -and $row -eq 4) {
            $rightPart = (" " * ($rm - 2)) + $spCol2 + $SPARK + $RST + " "
        }

        $lines += ((" " * $outerL) + $leftPart + $sb.ToString() + $rightPart + (" " * $outerR))
    }
    return $lines
}

function Render-ExpBar([int]$pct, [int]$barW, [int[]]$col) {
    $clamped = [Math]::Max(0, [Math]::Min(100, $pct))
    $fill = [int][Math]::Round(($clamped / 100.0) * $barW)
    $empty = [Math]::Max(0, $barW - $fill)
    return (Fg $col) + ($B_FULL * $fill) + (Fg @(52, 56, 70)) + ($B_SHD * $empty) + $RST
}

$cargoBinDir = Join-Path $env:USERPROFILE ".cargo\bin"
if ((Test-Path $cargoBinDir) -and ($env:PATH -notlike "*$cargoBinDir*")) {
    $env:PATH = "$cargoBinDir;$env:PATH"
}

$cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargoCmd) {
    Write-Host ""
    Write-Host "  ${BOLD}$(Fg @(255,215,70))$STAR Rust/Cargo not found on PATH — summoning Rustup installer...$RST"
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        winget install --id Rustlang.Rustup -e --source winget --accept-package-agreements --accept-source-agreements
    } else {
        $rustupExe = Join-Path $env:TEMP "rustup-init.exe"
        Invoke-WebRequest -Uri "https://win.rustup.rs/x86_64" -OutFile $rustupExe
        & $rustupExe -y
        Remove-Item $rustupExe -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path $cargoBinDir) { $env:PATH = "$cargoBinDir;$env:PATH" }
    $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargoCmd) {
        Write-Host "  $(Fg @(255,90,90))Rust installed! Please open a new PowerShell window and re-run this command.$RST"
        exit 1
    }
}

$repoUrl  = "https://github.com/c0zyblaster1/pokefact"
$outLog   = Join-Path $env:TEMP ("pokefact_out_" + [Guid]::NewGuid().ToString("N") + ".log")
$errLog   = Join-Path $env:TEMP ("pokefact_err_" + [Guid]::NewGuid().ToString("N") + ".log")
$env:CARGO_TERM_PROGRESS_WHEN = "never"

$tips = @(
    "PRO TIP: Press [T] during --battle to Terastallize for 2x STAB!",
    "PRO TIP: Flip [Left/Right] in FIGHT to browse a Pokemon's entire learnset!",
    "PRO TIP: Catch Pokemon with 6 Pokeball types in --battle to add to --box!",
    "PRO TIP: Try 'pokefact charizard-mega-x --vs gengar --animate' for live HUD!",
    "PRO TIP: Run 'pokefact --bgm' to launch the 8-track 8-bit chiptune jukebox!",
    "PRO TIP: Run 'pokefact --showcase mewtwo' and press [F] to animate all forms!",
    "PRO TIP: Try 'pokefact --tower gengar,charizard-mega-x,lucario' for 3v3!"
)

$isInteractive = $true
try { if ([Console]::IsOutputRedirected) { $isInteractive = $false } } catch { $isInteractive = $false }

$proc = $null
$sw = [System.Diagnostics.Stopwatch]::StartNew()
$exitCode = 1
$compiledCount = 0
$phaseText = "SUMMONING FROM GITHUB..."
$currentCrate = "Connecting to github.com/c0zyblaster1/pokefact"
$recentCrates = New-Object System.Collections.Generic.List[string]
$pct = 4
$seenFinish = $false

try {
    $proc = Start-Process -FilePath $cargoCmd.Source `
        -ArgumentList @("install", "--git", $repoUrl, "--force", "--color", "never") `
        -NoNewWindow -PassThru `
        -RedirectStandardOutput $outLog `
        -RedirectStandardError $errLog
    $null = $proc.Handle

    if ($isInteractive) {
        [Console]::Write("${ESC}[?1049h${ESC}[?25l${ESC}[2J")
    }

    $errPos = 0L
    $frame = 0

    while (-not $proc.HasExited) {
        if (Test-Path $errLog) {
            try {
                $fs = [System.IO.File]::Open($errLog, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
                try {
                    if ($fs.Length -gt $errPos) {
                        $null = $fs.Seek($errPos, [System.IO.SeekOrigin]::Begin)
                        $sr = New-Object System.IO.StreamReader($fs, [System.Text.Encoding]::UTF8, $true, 4096, $true)
                        while (-not $sr.EndOfStream) {
                            $ln = $sr.ReadLine()
                            if ([string]::IsNullOrWhiteSpace($ln)) { continue }
                            $t = $ln.Trim()
                            if ($t -match '^Updating\s+(.+)$') {
                                $phaseText = "SYNCING POKEDEX ARCHIVE"
                                $currentCrate = $t
                                if ($pct -lt 12) { $pct = 12 }
                            } elseif ($t -match '^Downloading\s+(.+)$' -or $t -match '^Downloaded\s+(.+)$') {
                                $phaseText = "DOWNLOADING CRATES"
                                $currentCrate = $t
                                if ($pct -lt 22) { $pct = 22 }
                            } elseif ($t -match '^Compiling\s+(\S+)\s+(\S+)') {
                                $cname = $Matches[1]
                                $cver  = $Matches[2]
                                $compiledCount++
                                if ($cname -eq "pokefact") {
                                    $phaseText = "FORGING POKEFACT BINARY"
                                    $pct = [Math]::Max($pct, 92)
                                } else {
                                    $phaseText = "FORGING DEPENDENCIES"
                                    $est = 22 + [int][Math]::Floor((1.0 - [Math]::Exp(-$compiledCount / 68.0)) * 70.0)
                                    if ($est -gt $pct) { $pct = [Math]::Min(90, $est) }
                                }
                                $currentCrate = "Forging $cname $cver"
                                $recentCrates.Add("$cname $cver")
                                if ($recentCrates.Count -gt 4) { $recentCrates.RemoveAt(0) }
                            } elseif ($t -match '^Finished\s+') {
                                $seenFinish = $true
                                $phaseText = "LOCKING MASTER BALL"
                                $currentCrate = $t
                                $pct = 97
                            } elseif ($t -match '^(Installing|Replacing)\s+') {
                                $phaseText = "REGISTERING TO PATH"
                                $currentCrate = $t
                                $pct = 99
                            }
                        }
                        $errPos = $fs.Position
                    }
                } finally { $fs.Dispose() }
            } catch {}
        }

        if ($isInteractive) {
            $dims = Get-TermSize
            $tw = $dims[0]; $th = $dims[1]
            $boxW = [Math]::Max(44, [Math]::Min(82, $tw - 4))
            $innerW = $boxW - 2
            $cw = $innerW - 2
            $col0 = [Math]::Max(1, [int][Math]::Floor(($tw - $boxW) / 2) + 1)

            $stage = if ($pct -ge 92 -or $seenFinish) { 3 } elseif ($pct -ge 68) { 2 } elseif ($pct -ge 34) { 1 } else { 0 }
            $pal = Get-StagePalette $stage $frame
            $ac = $pal.Accent
            $sub = $pal.Sub
            $bFg = Fg $ac
            $bv = $bFg + $VT + $RST
            $topLine = $bFg + $TL + ($HZ * $innerW) + $TR + $RST
            $sepLine = $bFg + $ML + ($HZ * $innerW) + $MR + $RST
            $botLine = $bFg + $BL + ($HZ * $innerW) + $BR + $RST

            $ballLines = Render-BallLines $stage $frame $cw
            $lv = [Math]::Max(1, [Math]::Min(100, $pct))
            $el = $sw.Elapsed
            $elStr = "{0:00}:{1:00}" -f [int]$el.TotalMinutes, $el.Seconds
            $barW = [Math]::Max(12, $cw - 24)
            $expBar = Render-ExpBar $pct $barW $ac
            $tip = $tips[[int][Math]::Floor($sw.Elapsed.TotalSeconds / 4.5) % $tips.Length]

            $rows = New-Object System.Collections.Generic.List[string]
            $rows.Add($topLine)
            $rows.Add($bv + " " + (Fg @(255,215,70)) + $BOLD + (Center-Str "$STAR  POKEFACT PRO CONSOLE INSTALLER  $STAR" $cw) + $RST + " " + $bv)
            $rows.Add($bv + " " + (Fg $sub) + (Center-Str "STAGE: $($pal.Name)  |  $phaseText  |  TIME $elStr" $cw) + $RST + " " + $bv)
            $rows.Add($sepLine)
            foreach ($bl in $ballLines) {
                $rows.Add($bv + " " + $bl + " " + $bv)
            }
            $rows.Add($sepLine)

            $lvLbl = Pad-Right ("LV.{0,3}" -f $lv) 7
            $pctLbl = ("{0,3}%" -f $pct)
            $barRow = (Fg @(255,220,85)) + $BOLD + $lvLbl + $RST + " " + $expBar + " " + (Fg $ac) + $BOLD + $pctLbl + $RST + (Fg @(165,180,205)) + (" ({0,3} cr)" -f $compiledCount) + $RST
            $visBar = 7 + 1 + $barW + 1 + 4 + 9
            $barPad = if ($cw -gt $visBar) { " " * ($cw - $visBar) } else { "" }
            $rows.Add($bv + " " + $barRow + $barPad + " " + $bv)

            $spin = @("|", "/", "-", "\")[$frame % 4]
            $rows.Add($bv + " " + (Fg @(120,240,255)) + $BOLD + (Pad-Right "$TRI [$spin] $currentCrate" $cw) + $RST + " " + $bv)

            if ($th -ge 22) {
                $rows.Add($sepLine)
                $logSlots = if ($th -ge 26) { 3 } else { 2 }
                for ($li = 0; $li -lt $logSlots; $li++) {
                    $idx = $recentCrates.Count - $logSlots + $li
                    if ($idx -ge 0 -and $idx -lt $recentCrates.Count) {
                        $cTxt = "  $DOT Compiled $($recentCrates[$idx])"
                        $cCol = if ($li -eq $logSlots - 1) { @(130, 240, 165) } else { @(125, 140, 165) }
                        $rows.Add($bv + " " + (Fg $cCol) + (Pad-Right $cTxt $cw) + $RST + " " + $bv)
                    } else {
                        $rows.Add($bv + " " + (Fg @(85,95,115)) + (Pad-Right "  $DOT Waiting for Cargo forge..." $cw) + $RST + " " + $bv)
                    }
                }
            }
            $rows.Add($sepLine)
            $rows.Add($bv + " " + (Fg @(180,205,235)) + (Center-Str $tip $cw) + $RST + " " + $bv)
            $rows.Add($botLine)

            $row0 = [Math]::Max(1, [int][Math]::Floor(($th - $rows.Count) / 2) + 1)
            $frameBuf = New-Object System.Text.StringBuilder
            $null = $frameBuf.Append("${ESC}[?2026h")
            for ($ri = 0; $ri -lt $rows.Count; $ri++) {
                $r1 = $row0 + $ri
                if ($r1 -le $th) {
                    $null = $frameBuf.Append("${ESC}[${r1};${col0}H" + $rows[$ri])
                }
            }
            $null = $frameBuf.Append("${ESC}[?2026l")
            [Console]::Write($frameBuf.ToString())
        }

        $frame = ($frame + 1) % 8
        Start-Sleep -Milliseconds 110
    }

    $proc.WaitForExit()
    $exitCode = $proc.ExitCode
} finally {
    if ($null -ne $proc -and (-not $proc.HasExited)) {
        try { $proc.Kill() } catch {}
    }
    if ($isInteractive) {
        [Console]::Write("${ESC}[?25h${ESC}[?1049l${RST}")
    }
}

$sw.Stop()
$totalSec = [int][Math]::Round($sw.Elapsed.TotalSeconds)

if ($exitCode -eq 0) {
    $dims = Get-TermSize
    $boxW = [Math]::Max(46, [Math]::Min(78, $dims[0] - 4))
    $innerW = $boxW - 2
    $cw = $innerW - 2
    $mg = " " * ([Math]::Max(1, [int][Math]::Floor(($dims[0] - $boxW) / 2)))
    $gFg = Fg @(255, 215, 70)
    $bv = $gFg + $VT + $RST
    $ballFinal = Render-BallLines 3 5 $cw

    Write-Host ""
    Write-Host ($mg + $gFg + $TL + ($HZ * $innerW) + $TR + $RST)
    Write-Host ($mg + $bv + " " + (Fg @(95, 245, 135)) + $BOLD + (Center-Str "$STAR  GOTCHA! POKEFACT WAS CAUGHT!  $STAR" $cw) + $RST + " " + $bv)
    Write-Host ($mg + $bv + " " + (Fg @(205, 135, 255)) + (Center-Str "MASTER BALL LOCKED  |  Forged $compiledCount crates in ${totalSec}s" $cw) + $RST + " " + $bv)
    Write-Host ($mg + $gFg + $ML + ($HZ * $innerW) + $MR + $RST)
    foreach ($bl in $ballFinal) {
        Write-Host ($mg + $bv + " " + $bl + " " + $bv)
    }
    Write-Host ($mg + $gFg + $ML + ($HZ * $innerW) + $MR + $RST)
    Write-Host ($mg + $bv + " " + (Fg @(120, 240, 255)) + $BOLD + (Center-Str "READY FOR ACTION — TRY THESE COMMANDS:" $cw) + $RST + " " + $bv)
    Write-Host ($mg + $bv + " " + (Fg @(230, 235, 245)) + (Center-Str "pokefact gengar -a  |  pokefact --showcase mewtwo" $cw) + $RST + " " + $bv)
    Write-Host ($mg + $bv + " " + (Fg @(255, 215, 110)) + (Center-Str "pokefact --battle charizard  |  pokefact --tower" $cw) + $RST + " " + $bv)
    Write-Host ($mg + $bv + " " + (Fg @(255, 145, 225)) + (Center-Str "pokefact charizard --vs gengar --animate  |  pokefact --bgm" $cw) + $RST + " " + $bv)
    Write-Host ($mg + $gFg + $BL + ($HZ * $innerW) + $BR + $RST)
    Write-Host ""
} else {
    Write-Host ""
    Write-Host "  $(Fg @(255, 85, 85))$BOLD$STAR POKEFACT BROKE FREE! (Build failed with exit code $exitCode)$RST"
    Write-Host "  $(Fg @(255, 215, 110))Last Cargo output:$RST"
    Write-Host ""
    if (Test-Path $errLog) {
        Get-Content $errLog -Tail 40 | ForEach-Object { Write-Host "  $_" }
    }
    if (Test-Path $outLog) {
        Get-Content $outLog -Tail 15 | ForEach-Object { Write-Host "  $_" }
    }
    Write-Host ""
}

Remove-Item $outLog, $errLog -Force -ErrorAction SilentlyContinue
if ($exitCode -ne 0) { exit $exitCode }
