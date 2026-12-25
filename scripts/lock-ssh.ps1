<#
.SYNOPSIS
Set a root SSH password on the speaker, to lock down the OPEN (empty-password)
root login that enable-ssh leaves behind. Run once, after enabling SSH.
PowerShell port of lock-ssh.sh. Needs ssh.exe.

.EXAMPLE
  $env:DEVICE_IP = "192.168.1.50"
  .\lock-ssh.ps1

.DESCRIPTION
Prompts for a new password (hidden), then over SSH remounts / read-write, runs
chpasswd, syncs and remounts / read-only. The password is piped to the speaker
on stdin, so it never appears on a command line or in a process list. The change
persists across reboots. Afterwards, SSH requires the password:
  ssh -o HostKeyAlgorithms=+ssh-rsa root@<ip>
The bridge keeps working; it does not use SSH.
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)] [string] $DeviceIp = $env:DEVICE_IP
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if (-not $DeviceIp) {
    Write-Error "No speaker IP. Set `$env:DEVICE_IP or pass it as an argument."
    exit 2
}

$SshArgs = @(
    "-o", "HostKeyAlgorithms=+ssh-rsa",
    "-o", "PubkeyAcceptedAlgorithms=+ssh-rsa",
    "-o", "StrictHostKeyChecking=accept-new",
    "-o", "ConnectTimeout=10",
    "root@$DeviceIp"
)

function Read-Plain([System.Security.SecureString]$Secure) {
    $b = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($Secure)
    try { [Runtime.InteropServices.Marshal]::PtrToStringBSTR($b) }
    finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($b) }
}

if ($env:BRIDGE_SSH_PASSWORD) {
    $pass = $env:BRIDGE_SSH_PASSWORD
} else {
    $p1 = Read-Host "New root password for $DeviceIp" -AsSecureString
    $p2 = Read-Host "Confirm" -AsSecureString
    $pass  = Read-Plain $p1
    if ($pass -ne (Read-Plain $p2)) { Write-Error "passwords do not match"; exit 1 }
}
if (-not $pass) { Write-Error "empty password refused"; exit 1 }

# Remote: make / writable only if needed, set the password from stdin (chpasswd),
# restore, and verify root's password field is now non-empty. One line, no
# double quotes, so it survives Windows/ssh/sh quoting.
$remote = "set -e; if touch /etc/.bridge-w 2>/dev/null; then rm -f /etc/.bridge-w; RW=0; else echo remounting rootfs read-write; mount -o remount,rw /; RW=1; fi; chpasswd; sync; [ `$RW = 1 ] && mount -o remount,ro /; grep -q '^root:[^:]' /etc/shadow && echo OK:-root-password-is-set || { echo ERROR:-still-empty; exit 1; }"

$stdin = [System.Text.Encoding]::ASCII.GetBytes("root:$pass`n")

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = "ssh"
$psi.Arguments = (($SshArgs + @($remote)) | ForEach-Object {
    if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
}) -join ' '
$psi.UseShellExecute = $false
$psi.RedirectStandardInput = $true
$p = [System.Diagnostics.Process]::Start($psi)
$p.StandardInput.BaseStream.Write($stdin, 0, $stdin.Length)
$p.StandardInput.Close()
$p.WaitForExit()
if ($p.ExitCode -ne 0) { Write-Error "setting the password failed (ssh exit $($p.ExitCode))"; exit 1 }

@"

Done. Root SSH now requires the password:
    ssh -o HostKeyAlgorithms=+ssh-rsa root@$DeviceIp
Keep it somewhere safe - there is no password recovery on the speaker other than
re-running enable-ssh (which does not reset it) or a factory reset.
"@ | Write-Host
