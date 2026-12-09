# Checks that the running Namehold window on Windows has drawn its interface.
#
# A process that stays up and creates its database proves nothing about the
# window: every Windows build from 0.6.0 to 0.9.0 did both with an empty one.
# This reads the window the way a screen reader does (UI Automation) and fails
# when the page inside it holds nothing: no text, no button, no field. It
# needs no special start of the app, but it must run in the same desktop
# session as the app (not over SSH).
#
# When the window is empty and WebView2's debugging port happens to be open,
# the page's uncaught exceptions are printed too: they say why. The port opens
# only for an app that was not started elevated, with either of
#   $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9222"
#   HKCU:\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments,
#     value "namehold-wallet.exe" = "--remote-debugging-port=9222"
#
#   powershell -ExecutionPolicy Bypass -File scripts/check-webview-window.ps1 [-WaitSeconds 30]
param([string]$ProcessName = "namehold-wallet", [int]$WaitSeconds = 30, [int]$Port = 9222)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

# What the page holds: every element under the window's Document that is not
# a bare container. Chromium builds this tree on the first request, so an
# empty answer is asked again until the time is up.
function Read-Page {
  $app = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue |
    Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
  if (-not $app) { return $null }
  $window = [Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
  $isDocument = New-Object Windows.Automation.PropertyCondition(
    [Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Document)
  $document = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $isDocument)
  if (-not $document) { return @{ Window = $window.Current.Name; Document = $false; Parts = @() } }
  $inside = $document.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
  $parts = @($inside | Where-Object {
      $_.Current.ControlType -ne [Windows.Automation.ControlType]::Pane -and
      $_.Current.ControlType -ne [Windows.Automation.ControlType]::Group
    })
  return @{ Window = $window.Current.Name; Document = $true; Parts = $parts }
}

# The page's uncaught exceptions over the debugging port, when it is open.
function Read-Exceptions {
  try {
    $page = @(Invoke-RestMethod "http://127.0.0.1:$Port/json" -TimeoutSec 2) |
      Where-Object { $_.type -eq "page" } | Select-Object -First 1
    if (-not $page) { return @() }
    $socket = New-Object System.Net.WebSockets.ClientWebSocket
    $none = [Threading.CancellationToken]::None
    $socket.ConnectAsync([Uri]$page.webSocketDebuggerUrl, $none).Wait()
    $ask = [Text.Encoding]::UTF8.GetBytes('{"id":1,"method":"Runtime.enable"}')
    $socket.SendAsync([ArraySegment[byte]]::new($ask), "Text", $true, $none).Wait()
    $found = @()
    $buffer = New-Object byte[] 1048576
    $until = (Get-Date).AddSeconds(3)
    while ((Get-Date) -lt $until) {
      $whole = New-Object IO.MemoryStream
      do {
        $read = $socket.ReceiveAsync([ArraySegment[byte]]::new($buffer), $none)
        if (-not $read.Wait(3000)) { return $found }
        $whole.Write($buffer, 0, $read.Result.Count)
      } while (-not $read.Result.EndOfMessage)
      $message = [Text.Encoding]::UTF8.GetString($whole.ToArray()) | ConvertFrom-Json
      if ($message.method -eq "Runtime.exceptionThrown") {
        $d = $message.params.exceptionDetails
        $found += "$($d.text) $($d.exception.description)".Trim()
      }
    }
    return $found
  } catch { return @() }
}

$page = $null
$deadline = (Get-Date).AddSeconds($WaitSeconds)
do {
  $page = Read-Page
  if ($page -and $page.Parts.Count -gt 0) { break }
  Start-Sleep -Seconds 1
} while ((Get-Date) -lt $deadline)

if (-not $page) { throw "no window of $ProcessName was found within $WaitSeconds s" }
Write-Output "window: $($page.Window)"
Write-Output "page found in the window: $($page.Document)"
Write-Output "elements on the page: $($page.Parts.Count)"
$text = @($page.Parts | ForEach-Object { $_.Current.Name } | Where-Object { $_ -and $_.Trim() } | Select-Object -First 6) -join " | "
Write-Output "text: $(if ($text.Length -gt 240) { $text.Substring(0, 240) } else { $text })"
if ($page.Parts.Count -lt 1) {
  $exceptions = @(Read-Exceptions)
  foreach ($e in $exceptions) { Write-Output "uncaught exception: $e" }
  if ($exceptions.Count -eq 0) { Write-Output "(the page's exceptions could not be read: its debugging port is not open)" }
  throw "the window is empty: the interface did not mount"
}
Write-Output "the interface is drawn"
