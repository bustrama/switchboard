# Live monitor for testing Switchboard. Reads Switchboard's log and shows, in big colours,
# which headset state it sees and which microphone Windows is really using as default.
# Usage:  powershell -File scripts\watch.ps1

$log = Join-Path $env:APPDATA 'Switchboard\switchboard.log'
$last = ''
$events = New-Object System.Collections.Generic.List[string]
$prevAt = $null

function Show($def, $hs) {
    Clear-Host
    Write-Host ''
    $hsColor = if ($hs -like 'ON*') { 'Green' } elseif ($hs -eq 'OFF') { 'Red' } else { 'DarkGray' }
    Write-Host '   HEADSET   ' -NoNewline -ForegroundColor White
    Write-Host (" $hs ") -ForegroundColor Black -BackgroundColor $hsColor
    Write-Host ''
    $defColor = if ($def -like '*HyperX*') { 'Green' } elseif ($def -like '*Seiren*') { 'Cyan' } else { 'Yellow' }
    Write-Host '   ACTIVE MIC' -NoNewline -ForegroundColor White
    Write-Host (" $def ") -ForegroundColor Black -BackgroundColor $defColor
    Write-Host ''
    Write-Host '   ---- changes (newest last) ----' -ForegroundColor DarkGray
    $events | Select-Object -Last 12 | ForEach-Object { Write-Host "   $_" }
}

Show '...' '...'
while ($true) {
    if (Test-Path $log) {
        $line = Get-Content $log -Tail 40 | Where-Object { $_ -match ' state \| ' } | Select-Object -Last 1
        if ($line -and $line -ne $last) {
            $last = $line
            $time = ($line -split ' ')[0]
            $def = if ($line -match 'default=(.*?) \| headset') { $Matches[1] } else { '?' }
            $hs = if ($line -match 'headset=(.*?) \| rows') { $Matches[1] } else { '?' }
            $now = Get-Date
            $gap = if ($prevAt) { ' (+{0:N1}s)' -f ($now - $prevAt).TotalSeconds } else { '' }
            $prevAt = $now
            $events.Add(("{0}  headset={1,-22} mic={2}{3}" -f $now.ToString('HH:mm:ss'), $hs, $def, $gap))
            Show $def $hs
        }
    }
    Start-Sleep -Milliseconds 200
}
