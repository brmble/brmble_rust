# Installs, repairs and removes Brmble for real, in the profile of whoever starts it. Only for the throw-away computers
# of GitHub, so it refuses to run anywhere else.
#
# After every step it looks whether an old Brmble that it laid out, which is not a real one, is still the same.
param(
    [Parameter(Mandatory)] [string] $Setup,
    # The unpacked zip that Setup was made from.
    [Parameter(Mandatory)] [string] $Files,
    # A folder for the logs of Setup.
    [Parameter(Mandatory)] [string] $Logs
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This removes Brmble and its data. It is only for the computers of GitHub'
}

$program = "$env:LOCALAPPDATA\Programs\Brmble Voice"
# What the uninstaller needs, and the file of somebody else.
$others = '^(unins000\..+|my own\.txt)$'
$data = "$env:LOCALAPPDATA\Brmble Voice"
$menu = [Environment]::GetFolderPath('Programs')
$desktop = [Environment]::GetFolderPath('DesktopDirectory')
$list = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
$settings = '{"no_update_check": true}'

function Assert($holds, $otherwise) {
    if (-not $holds) { throw $otherwise }
}

# Every file below this folder with its hash, except those that $except names.
function Get-Contents($folder, $except = '^$') {
    if (-not (Test-Path $folder)) { return }
    $folder = (Resolve-Path $folder).Path
    Get-ChildItem $folder -Recurse -File -Force | ForEach-Object {
        $name = $_.FullName.Substring($folder.Length + 1)
        if ($name -notmatch $except) { "$name $((Get-FileHash $_.FullName).Hash)" }
    } | Sort-Object
}

function Write-File($path, $text) {
    New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
    Set-Content -Path $path -Value $text -NoNewline
}

# What the old Brmble has on a computer, and "Brmble" as its name for Windows.
$old = "$env:APPDATA\Brmble", "$env:LOCALAPPDATA\Brmble"
foreach ($name in 'config.json', 'servers.json', 'identity.pfx', 'certs\old.pfx') { Write-File "$($old[0])\$name" $name }
foreach ($name in 'Update.exe', 'current\Brmble.Client.exe', 'WebView2\old', 'audio.log') {
    Write-File "$($old[1])\$name" $name
}
foreach ($place in $menu, $desktop) { Write-File "$place\Brmble.lnk" 'old' }
New-Item "$list\Brmble" -Force | Set-ItemProperty -Name DisplayName -Value Brmble

function Get-Old {
    $old | ForEach-Object { Get-Contents $_ }
    foreach ($place in $menu, $desktop) { (Get-FileHash "$place\Brmble.lnk").Hash }
    (Get-ItemProperty "$list\Brmble").DisplayName
}
$before = Get-Old
Assert ($before.Count -eq 11) "The false old Brmble has $($before.Count) parts"

$step = 0
function Invoke-Step($what, $path, $arguments) {
    $script:step += 1
    $log = "$Logs\$step-$($what -replace '\W+', '-').log"
    Write-Host "== $step. $what"
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$log`"") + $arguments
    $run = Start-Process $path -ArgumentList $arguments -PassThru
    $null = $run.Handle # Without this there is no exit code later.
    Assert $run.WaitForExit(120000) "$what does not end"
    Assert (-not (Compare-Object $before (Get-Old))) "$what changed something of the old Brmble"
    $said = Get-Content -Raw $log
    Assert ($said -notmatch 'Internal error|Runtime error') "$what has a fault of its own, see its log"
    @{ Code = $run.ExitCode; Log = $said }
}

function Install($what, $arguments = @()) {
    $run = Invoke-Step $what $Setup $arguments
    Assert ($run.Code -eq 0) "Setup ended with code $($run.Code)"
    $different = Compare-Object (Get-Contents $Files) (Get-Contents $program $others)
    Assert (-not $different) "These files are not those of the zip: $($different | Out-String)"
    Assert (-not (Test-Path "$program\Brmble update")) 'The folder of the update is still there'
    $run
}

function Start-Brmble($path) {
    $app = Start-Process $path -PassThru
    $null = $app.Handle
    foreach ($second in 1..60) {
        Start-Sleep 1
        $app.Refresh()
        Assert (-not $app.HasExited) "Brmble ended by itself with code $($app.ExitCode)"
        if ($app.MainWindowTitle -eq 'Brmble' -and (Test-Path "$data\lock")) { return $app }
    }
    throw 'Brmble shows no window'
}

function Stop-Brmble($app) {
    $null = $app.CloseMainWindow()
    Assert $app.WaitForExit(15000) 'Brmble goes on without a window'
    Assert ($app.ExitCode -eq 0) "Brmble ended with code $($app.ExitCode)"
}

Write-File "$data\settings.json" $settings

$null = Install 'Install'
$entry = Get-ItemProperty "$list\BrmbleVoice_is1"
Assert ($entry.DisplayName -eq 'Brmble Voice') "Windows calls it '$($entry.DisplayName)'"
Assert (-not $entry.PSObject.Properties['DisplayVersion']) 'Windows shows a version, which the next update makes wrong'
$link = (New-Object -ComObject WScript.Shell).CreateShortcut("$menu\Brmble Voice.lnk")
Assert ($link.TargetPath -eq "$program\Brmble.exe") "The start menu opens '$($link.TargetPath)'"
Assert (-not (Test-Path "$desktop\Brmble Voice.lnk")) 'It put a shortcut on the desktop that nobody asked for'

$app = Start-Brmble "$program\Brmble.exe"
$null = Install 'Install while it runs' '/TASKS=desktop'
Assert $app.WaitForExit(1000) 'Setup went on with an open Brmble'
Assert ($app.ExitCode -eq 0) "Setup ended Brmble with code $($app.ExitCode)"
Assert (Test-Path "$desktop\Brmble Voice.lnk") 'There is no shortcut on the desktop'

# Only the file "lock" says that this one is there.
$copy = "$env:RUNNER_TEMP\from the zip"
Copy-Item $Files $copy -Recurse
$app = Start-Brmble "$copy\Brmble.exe"
$null = Install 'Install while a copy runs elsewhere'
Assert $app.WaitForExit(1000) 'Setup went on with an open copy of Brmble'
Assert ($app.ExitCode -eq 0) "Setup ended the copy with code $($app.ExitCode)"

# Somebody has the program open whom Setup cannot close: this script.
Write-File "$program\Brmble update\old.exe" 'old'
$same = Get-Contents $program
$held = [IO.File]::Open("$program\Brmble.exe", 'Open', 'Read', 'Read')
$run = Invoke-Step 'Install over a file that is held' $Setup '/NOCLOSEAPPLICATIONS'
$held.Close()
Assert ($run.Code -ne 0) 'Setup says that it replaced a file that it cannot replace'
Assert ($run.Log -match 'Brmble is still open') 'Setup did not ask'
Assert (-not (Compare-Object $same (Get-Contents $program))) 'It changed something before it asked'
Stop-Brmble (Start-Brmble "$program\Brmble.exe")

# As after a loss of power between the two steps of an update.
New-Item -ItemType Directory -Force "$program\Brmble update" | Out-Null
Move-Item -Force "$program\Brmble.exe" "$program\Brmble update\old.exe"
foreach ($name in 'lock', 'failed.exe', 'new\Brmble.exe', 'new\licences\a.txt', 'texts\README.txt') {
    Write-File "$program\Brmble update\$name" 'half'
}
$null = Install 'Repair half an update'

$app = Start-Brmble "$program\Brmble.exe"
$run = Invoke-Step 'Uninstall while it runs' "$program\unins000.exe"
Assert ($run.Code -ne 0) 'It says that it removed a program that runs'
Assert (-not $app.HasExited) 'The uninstaller closed Brmble'
Assert (-not (Compare-Object (Get-Contents $Files) (Get-Contents $program $others))) 'It removed a part'
Stop-Brmble $app

function Uninstall($what, $arguments = @()) {
    # What an update can leave or bring, and something that is not ours.
    Write-File "$program\Brmble update\texts\licences\more.txt" 'update'
    Write-File "$program\licences\more.txt" 'update'
    Write-File "$program\my own.txt" 'mine'
    $run = Invoke-Step $what "$program\unins000.exe" $arguments
    Assert ($run.Code -eq 0) "The uninstaller ended with code $($run.Code)"
    # It deletes itself, a moment after it ended.
    foreach ($try in 1..50) { if (Test-Path "$program\unins000.exe") { Start-Sleep -Milliseconds 200 } }
    $left = Get-ChildItem $program -Recurse -Force | ForEach-Object Name
    Assert ("$left" -eq 'my own.txt') "This is left of the program: $left"
    foreach ($gone in "$menu\Brmble Voice.lnk", "$desktop\Brmble Voice.lnk", "$list\BrmbleVoice_is1") {
        Assert (-not (Test-Path $gone)) "$gone is still there"
    }
}

$kept = Get-Contents $data
Assert ("$kept" -match 'settings\.json') "The data are not there: $kept"
Uninstall 'Uninstall'
Assert ("$kept" -eq "$(Get-Contents $data)") 'The data changed, and nobody asked for that'

$null = Install 'Install once more' '/TASKS=desktop'
Uninstall 'Uninstall with the data' '/REMOVEDATA=yes'
Assert (-not (Test-Path $data)) 'The data are still there'
Write-Host "All $step steps went well"
