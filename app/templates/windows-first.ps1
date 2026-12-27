# Runs once, when Windows Server has installed itself: drivers, guest agent and
# keyboards. Microman then changes to the fast hardware and starts it again.
$ErrorActionPreference = 'Continue'
$place = 'C:\ProgramData\Microman'
New-Item -ItemType Directory -Force $place | Out-Null
Start-Transcript "$place\install.log" | Out-Null
# Without the question whether other PCs may find it. The answer is then no.
New-Item -Force HKLM:\SYSTEM\CurrentControlSet\Control\Network\NewNetworkWindowOff | Out-Null
$tools = Get-PSDrive -PSProvider FileSystem | ForEach-Object { Join-Path $_.Root 'virtio-win-guest-tools.exe' } | Where-Object { Test-Path $_ } | Select-Object -First 1
$code = -1
if ($tools) { $code = (Start-Process $tools -ArgumentList '/install', '/quiet', '/norestart' -Wait -PassThru).ExitCode }
"drivers: $code"
# Lets the screen follow the size of the window. The installer above leaves it out.
$year = if ([Environment]::OSVersion.Version.Build -ge 26100) { '2k25' } else { '2k22' }
$from = Get-PSDrive -PSProvider FileSystem | ForEach-Object { Join-Path $_.Root "viogpudo\$year\amd64" } | Where-Object { Test-Path "$_\vgpusrv.exe" } | Select-Object -First 1
if ($from) {
    $to = "$env:ProgramFiles\Virtio-Win\Viogpudo"
    New-Item -ItemType Directory -Force $to | Out-Null
    Copy-Item "$from\vgpusrv.exe", "$from\viogpuap.exe" $to
    & "$to\vgpusrv.exe" -i
}
# Off in a new Windows Server 2022.
Set-Service Audiosrv -StartupType Automatic
$list = New-WinUserLanguageList en-US
$list[0].InputMethodTips.Clear()
'@KEYBOARDS@'.Split(' ') | ForEach-Object { $list[0].InputMethodTips.Add($_) }
Set-WinUserLanguageList $list -Force
powercfg /change monitor-timeout-ac 0
# The answers had the password.
Remove-Item -Force -ErrorAction SilentlyContinue C:\Windows\Panther\unattend*.xml, C:\Windows\Panther\Unattend\unattend*.xml, C:\Windows\System32\Sysprep\unattend.xml
Set-Content "$place\ready.txt" $code
Stop-Transcript | Out-Null
