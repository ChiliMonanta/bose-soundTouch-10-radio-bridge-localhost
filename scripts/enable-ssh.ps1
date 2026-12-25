<#
.SYNOPSIS
Enable (and optionally persist) root SSH on a SoundTouch 10 speaker.
PowerShell port of enable-ssh.sh.

.EXAMPLE
  $env:DEVICE_IP = "192.168.1.50"
  ./scripts/enable-ssh.ps1

.DESCRIPTION
On firmware 26.0.1 or older the speaker passes some ETAP configuration URLs
through a shell, so a value like
  http://host;touch /tmp/remote_services;/etc/init.d/sshd start
makes it run those commands. We inject that into margeServerUrl and
`envswitch boseurls`, reboot, and at boot the speaker re-evaluates the URL,
creates the SSH marker and starts dropbear. Then you can log in as root.

Two markers, two lifetimes:
  /tmp/remote_services       SSH for THIS boot only (/tmp is wiped on reboot).
  /mnt/nv/remote_services    persistent: survives reboots. This script offers to
                             create it once SSH is up (-Persist / the prompt).

NOTE: this leaves margeServerUrl / boseurls holding the injection string.
Restore them afterwards - the bridge does it via self-config, or point the URLs
at the bridge manually (README "Speaker configuration"). A reboot with a marge
account set can wipe the local presets; the script warns if it detects one.
Requires the Windows OpenSSH client (ssh.exe).
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)] [string] $DeviceIp = $env:DEVICE_IP,
    [switch] $Persist,
    [switch] $NoPersist,
    [Alias("y")] [switch] $Yes,
    [string] $Srv = "http://127.0.0.1:8081",   # carrier only; need not resolve
    [int]    $Delay = 7,                        # seconds between ETAP commands
    [int]    $Wait  = 240                       # seconds to wait for the reboot
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if (-not $DeviceIp) {
    Write-Error "No speaker IP. Set `$env:DEVICE_IP = '192.168.1.50' (or pass it as an argument)."
    exit 2
}

$SshOpts = @(
    "-o", "HostKeyAlgorithms=+ssh-rsa",
    "-o", "PubkeyAcceptedAlgorithms=+ssh-rsa",
    "-o", "StrictHostKeyChecking=accept-new",
    "-o", "ConnectTimeout=10"
)

function Test-Port([int]$P, [int]$TimeoutMs = 2000) {
    $c = New-Object System.Net.Sockets.TcpClient
    try {
        $iar = $c.BeginConnect($DeviceIp, $P, $null, $null)
        if ($iar.AsyncWaitHandle.WaitOne($TimeoutMs) -and $c.Connected) { $c.EndConnect($iar); return $true }
        return $false
    } catch { return $false } finally { $c.Close() }
}

# Send ETAP commands (port 17000), one per line with a delay. Tolerant: the
# final `sys reboot` drops the connection.
function Send-Etap([string[]]$Commands) {
    $client = New-Object System.Net.Sockets.TcpClient
    try { $client.Connect($DeviceIp, 17000) }
    catch { Write-Error "cannot reach ETAP on ${DeviceIp}:17000"; exit 1 }
    $stream = $client.GetStream()
    foreach ($cmd in $Commands) {
        try {
            $bytes = [System.Text.Encoding]::ASCII.GetBytes("$cmd`r`n")
            $stream.Write($bytes, 0, $bytes.Length); $stream.Flush()
        } catch { }
        Start-Sleep -Seconds $Delay
    }
    try { $client.Close() } catch { }
}

function Invoke-SshSpeaker([string]$RemoteCmd) {
    & ssh @SshOpts "root@$DeviceIp" $RemoteCmd
    return $LASTEXITCODE
}

# After persisting SSH, offer to set a root password. Persistent SSH + the
# firmware's empty root password = an open root login that survives every reboot.
# Delegates to lock-ssh.ps1 (shipped alongside) so the chpasswd logic lives once.
function Invoke-LockSshOffer {
    $lock = Join-Path (Split-Path -Parent $PSCommandPath) "lock-ssh.ps1"
    Write-Host "`nSSH is now PERSISTENT, and root still has NO password - anyone on your"
    Write-Host "network can log in as root. Setting a root password is strongly recommended."
    if (-not (Test-Path $lock)) {
        Write-Host "Set one with:  `$env:DEVICE_IP='$DeviceIp'; .\lock-ssh.ps1"
        return
    }
    if ($Yes) {
        if ($env:BRIDGE_SSH_PASSWORD) { & $lock $DeviceIp }
        else { Write-Host "Set one now with:  `$env:DEVICE_IP='$DeviceIp'; & '$lock'" }
        return
    }
    $ans = Read-Host "Set a root SSH password now? [y/N]"
    if ($ans -match '^(y|yes)$') { & $lock $DeviceIp }
    else { Write-Host "Skipped. Set one later with:  & '$lock'" }
}

Write-Host "`n== Target speaker: $DeviceIp"
$skipEnable = $false
if (Test-Port 22) {
    Write-Host "Port 22 is ALREADY open - SSH may already be enabled."
    if ((Invoke-SshSpeaker 'echo ok') -eq 0) {
        Write-Host "Confirmed: root SSH already works. Skipping the injection/reboot."
        $skipEnable = $true
    }
}

if (-not $skipEnable) {
    # Warn (don't block) if a marge account is set: the reboot can wipe presets.
    try {
        $info = (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 "http://${DeviceIp}:8090/info").Content
        if ($info -match '<margeAccountUUID>([^<]+)</margeAccountUUID>') {
            Write-Host "`n!! WARNING: a marge account is set ($($Matches[1]))."
            Write-Host "   The reboot below can wipe the local presets. Ctrl-C to abort."
            if (-not $Yes) { Start-Sleep -Seconds 5 }
        }
    } catch { }

    $inj = "$Srv;touch /tmp/remote_services;/etc/init.d/sshd start"
    Write-Host "`n== Injecting the SSH-enable payload over ETAP and rebooting"
    Write-Host "   margeServerUrl / boseurls <- $inj"
    Send-Etap @(
        "sys configuration margeServerUrl `"$inj`"",
        "envswitch boseurls set `"$inj`" `"$Srv/updates/soundtouch`"",
        "sys reboot"
    )
    Write-Host "   sent; the speaker is rebooting."

    Write-Host "`n== Waiting for the speaker to come back (up to ${Wait}s)"
    Start-Sleep -Seconds 20
    $deadline = (Get-Date).AddSeconds($Wait)
    while (-not (Test-Port 22)) {
        if ((Get-Date) -ge $deadline) {
            Write-Error "port 22 did not open within ${Wait}s. Try: ssh $($SshOpts -join ' ') root@$DeviceIp"
            exit 1
        }
        Write-Host -NoNewline "."; Start-Sleep -Seconds 3
    }
    Write-Host " port 22 is open."
}

Write-Host "`n== Verifying root SSH"
if ((Invoke-SshSpeaker 'echo "login ok: $(uname -srm)"') -ne 0) {
    Write-Error "port 22 is open but the SSH login failed. Try: ssh $($SshOpts -join ' ') root@$DeviceIp"
    exit 1
}

# --- Persist across reboots -------------------------------------------------
$doPersist = $false
if     ($Persist)   { $doPersist = $true }
elseif ($NoPersist) { $doPersist = $false }
elseif ($Yes)       { $doPersist = $true }
else {
    $ans = Read-Host "`nPersist SSH across reboots (touch /mnt/nv/remote_services)? [y/N]"
    if ($ans -match '^(y|yes)$') { $doPersist = $true }
}

if ($doPersist) {
    Write-Host "`n== Persisting SSH (/mnt/nv/remote_services)"
    if ((Invoke-SshSpeaker 'touch /mnt/nv/remote_services && echo "persisted: /mnt/nv/remote_services"') -eq 0) {
        Write-Host "SSH will now stay enabled across reboots."
        Invoke-LockSshOffer
    } else {
        Write-Warning "could not create /mnt/nv/remote_services."
    }
}

@"

== Done. SSH is enabled on $DeviceIp.

Log in:
    ssh -o HostKeyAlgorithms=+ssh-rsa root@$DeviceIp

Persist across reboots (if you didn't above; /tmp is wiped on each boot):
    ssh -o HostKeyAlgorithms=+ssh-rsa root@$DeviceIp 'touch /mnt/nv/remote_services'

Lock down root login (root has NO password by default):
    `$env:DEVICE_IP='$DeviceIp'; .\lock-ssh.ps1

Restore the server URLs (margeServerUrl / boseurls still hold the injection):
  - the bridge fixes them itself via self-config once installed, or
  - point them at the bridge manually (README "Speaker configuration").
"@ | Write-Host
