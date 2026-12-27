# Runs once, when Windows Server has installed itself: drivers, guest agent and
# keyboards. Microman then changes to the fast hardware and starts it again.
$ErrorActionPreference = 'Continue'
$place = 'C:\ProgramData\Microman'
New-Item -ItemType Directory -Force $place | Out-Null
Start-Transcript "$place\install.log" | Out-Null
$tools = Get-PSDrive -PSProvider FileSystem | ForEach-Object { Join-Path $_.Root 'virtio-win-guest-tools.exe' } | Where-Object { Test-Path $_ } | Select-Object -First 1
$code = -1
if ($tools) { $code = (Start-Process $tools -ArgumentList '/install', '/quiet', '/norestart' -Wait -PassThru).ExitCode }
"drivers: $code"
$list = New-WinUserLanguageList en-US
$list[0].InputMethodTips.Clear()
'@KEYBOARDS@'.Split(' ') | ForEach-Object { $list[0].InputMethodTips.Add($_) }
Set-WinUserLanguageList $list -Force
powercfg /change monitor-timeout-ac 0
# The answers had the password.
Remove-Item -Force -ErrorAction SilentlyContinue C:\Windows\Panther\unattend.xml, C:\Windows\Panther\Unattend\unattend.xml, C:\Windows\System32\Sysprep\unattend.xml
Set-Content "$place\ready.txt" $code
Stop-Transcript | Out-Null
