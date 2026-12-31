# Installs BillCraft, opens it, takes a picture of the window and uninstalls it again.
# For CI: it changes the installed programs of the signed-in user.
param(
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Picture
)
$ErrorActionPreference = 'Stop'
$Picture = [IO.Path]::GetFullPath($Picture, (Get-Location).Path)
$app = Join-Path $env:LOCALAPPDATA 'Programs\BillCraft'
$data = Join-Path $env:RUNNER_TEMP 'billcraft-window'

function Install {
    $setup = Start-Process $Installer '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait -PassThru
    if ($setup.ExitCode -ne 0) { throw "The installer failed: $($setup.ExitCode)" }
}

function Wait-For($what, $test) {
    foreach ($attempt in 1..60) {
        try { if ($result = & $test) { return $result } } catch { }
        Start-Sleep -Milliseconds 500
    }
    throw "Waited too long for $what"
}

Install
foreach ($file in 'billcraft.exe', 'billcraft-cosign.exe', 'Cosign-LICENSE.txt', 'Noto-Sans-LICENSE.txt') {
    if (-not (Test-Path "$app\$file")) { throw "$file was not installed" }
}
if ((Get-Item "$app\billcraft.exe").VersionInfo.ProductName -ne 'BillCraft') { throw 'The app has no version and icon' }
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'BillCraft.lnk'
if (-not (Test-Path $shortcut)) { throw 'The Start menu has no BillCraft' }

$process = Start-Process "$app\billcraft.exe" '--port', '8799', '--data', $data -PassThru
try {
    Wait-For 'the web interface' { (Invoke-WebRequest 'http://127.0.0.1:8799/api/auth').StatusCode -eq 200 } | Out-Null
    Wait-For 'the window' { $process.Refresh(); $process.MainWindowTitle -eq 'BillCraft' } | Out-Null
    # The bar and the page are drawn by WebView2, which starts after the window.
    Start-Sleep 10
    if ($process.HasExited) { throw "BillCraft stopped: $($process.ExitCode)" }

    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $screen = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = [Drawing.Bitmap]::new($screen.Width, $screen.Height)
    [Drawing.Graphics]::FromImage($image).CopyFromScreen($screen.Location, [Drawing.Point]::Empty, $screen.Size)
    $image.Save($Picture)

    $process.CloseMainWindow() | Out-Null
    if (-not $process.WaitForExit(20000)) { throw 'BillCraft did not stop when its window was closed' }
    if ($process.ExitCode -ne 0) { throw "BillCraft ended with $($process.ExitCode)" }
} finally {
    if (-not $process.HasExited) { $process.Kill() }
}
if (-not (Test-Path "$data\billcraft.sqlite3")) { throw 'The data folder has no database' }

# An update installs over the earlier version.
Install
$uninstall = Start-Process "$app\unins000.exe" '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait -PassThru
if ($uninstall.ExitCode -ne 0) { throw "The uninstaller failed: $($uninstall.ExitCode)" }
# Nothing may stay behind, such as browser data beside the program.
Wait-For 'the uninstaller' { -not (Test-Path $app) } | Out-Null
if (-not (Test-Path "$data\billcraft.sqlite3")) { throw 'The uninstaller removed the data' }
