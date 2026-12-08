# Checks that the running Namehold window on Windows has drawn its interface.
#
# The app must have been started with WebView2's debugging port open, by
# either of:
#   $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9222"
#   HKCU:\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments,
#     value "namehold-wallet.exe" = "--remote-debugging-port=9222"
# (GitHub's Windows runners take only the second).
# This reads the page over that port and fails when React has mounted nothing
# (an empty window), printing the page's uncaught exceptions, which say why.
# A process that stays up and creates its database proves nothing about the
# window: every Windows build from 0.6.0 to 0.9.0 did both with an empty one.
#
#   pwsh scripts/check-webview-window.ps1 [-Port 9222] [-WaitSeconds 30]
param([int]$Port = 9222, [int]$WaitSeconds = 30)
$ErrorActionPreference = "Stop"

# The page target, once the WebView is up.
$page = $null
$deadline = (Get-Date).AddSeconds($WaitSeconds)
while (-not $page -and (Get-Date) -lt $deadline) {
  try {
    $page = @(Invoke-RestMethod "http://127.0.0.1:$Port/json" -TimeoutSec 3) |
      Where-Object { $_.type -eq "page" } | Select-Object -First 1
  } catch { }
  if (-not $page) { Start-Sleep -Seconds 1 }
}
if (-not $page) {
  # Say what is there, so the reason can be read from the log.
  $views = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'")
  $withPort = @($views | Where-Object { $_.CommandLine -like "*--remote-debugging-port=$Port*" })
  Write-Output "WebView2 processes: $($views.Count), started with the debugging port: $($withPort.Count)"
  $views | Select-Object -First 1 | ForEach-Object { Write-Output "first WebView2 command line: $($_.CommandLine)" }
  $listening = @(Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue)
  Write-Output "listeners on port ${Port}: $($listening.Count)"
  Write-Output "session of this check: $((Get-Process -Id $PID).SessionId); sessions of the WebView2 processes: $(($views | ForEach-Object { $_.SessionId } | Sort-Object -Unique) -join ', ')"
  throw "no WebView page answered on port $Port within $WaitSeconds s: was the app started with the debugging port?"
}

$socket = New-Object System.Net.WebSockets.ClientWebSocket
$none = [Threading.CancellationToken]::None
$socket.ConnectAsync([Uri]$page.webSocketDebuggerUrl, $none).Wait()
$script:nextId = 0
$script:pending = $null
$script:buffer = New-Object byte[] 1048576
$script:partial = New-Object IO.MemoryStream
$script:exceptions = @()

# One whole message, or $null when none arrives within $ms. A message that is
# still arriving when the time runs out is kept for the next call.
function Receive-Message([int]$ms) {
  $until = (Get-Date).AddMilliseconds($ms)
  while ($true) {
    if (-not $script:pending) {
      $script:pending = $socket.ReceiveAsync([ArraySegment[byte]]::new($script:buffer), $none)
    }
    $left = [int][Math]::Max(0, ($until - (Get-Date)).TotalMilliseconds)
    if (-not $script:pending.Wait($left)) { return $null }
    $got = $script:pending.Result
    $script:pending = $null
    $script:partial.Write($script:buffer, 0, $got.Count)
    if ($got.EndOfMessage) {
      $text = [Text.Encoding]::UTF8.GetString($script:partial.ToArray())
      $script:partial = New-Object IO.MemoryStream
      return $text
    }
  }
}

function Note-Event($message) {
  if ($message.method -eq "Runtime.exceptionThrown") {
    $d = $message.params.exceptionDetails
    $script:exceptions += "$($d.text) $($d.exception.description)".Trim()
  }
}

function Send-Command([string]$method, $params = @{}) {
  $script:nextId++
  $id = $script:nextId
  $json = @{ id = $id; method = $method; params = $params } | ConvertTo-Json -Depth 10 -Compress
  $bytes = [Text.Encoding]::UTF8.GetBytes($json)
  $socket.SendAsync([ArraySegment[byte]]::new($bytes), "Text", $true, $none).Wait()
  while ($true) {
    $raw = Receive-Message 20000
    if ($null -eq $raw) { throw "the page did not answer $method" }
    $message = $raw | ConvertFrom-Json
    if ($message.id -eq $id) { return $message }
    Note-Event $message
  }
}

# Enabling the runtime also reports the exceptions thrown before this attached.
Send-Command "Runtime.enable" | Out-Null
$settle = (Get-Date).AddSeconds(2)
while ((Get-Date) -lt $settle) {
  $raw = Receive-Message 300
  if ($raw) { Note-Event ($raw | ConvertFrom-Json) }
}
$expression = 'JSON.stringify({ url: location.href, mounted: (document.getElementById("root") || {}).childElementCount || 0, text: (document.body ? document.body.innerText : "").replace(/\s+/g, " ").slice(0, 120) })'
$state = (Send-Command "Runtime.evaluate" @{ expression = $expression; returnByValue = $true }).result.result.value | ConvertFrom-Json

Write-Output "page: $($state.url)"
Write-Output "mounted elements under #root: $($state.mounted)"
Write-Output "text: $($state.text)"
foreach ($e in $script:exceptions) { Write-Output "uncaught exception: $e" }
if ($state.mounted -lt 1) {
  throw "the window is empty: the interface did not mount ($($script:exceptions.Count) uncaught exception(s), listed above)"
}
Write-Output "the interface is drawn"
