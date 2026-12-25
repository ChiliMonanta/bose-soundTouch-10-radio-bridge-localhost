<#
.SYNOPSIS
Install, update or uninstall bose-bridge on a SoundTouch speaker over SSH
(PowerShell port of install.sh - identical device-side behavior).

.EXAMPLE
  $env:DEVICE_IP = "192.168.1.50"
  ./scripts/install.ps1                      # install / update
  ./scripts/install.ps1 -Uninstall
  ./scripts/install.ps1 192.168.1.50 -ForceConfig

Layout on the speaker:
  /mnt/nv/bose-bridge/bose-bridge        binary
  /mnt/nv/bose-bridge/bose-bridge.yaml   config (kept on update unless -ForceConfig)
  /mnt/nv/bose-bridge/run.sh             supervisor with restart limit
  /etc/init.d/S99bose-bridge             tiny boot hook (only rootfs change)

Needs the Windows OpenSSH client (ssh.exe) and passwordless/key root login
(set up with enable-ssh). Build the binary first: see docs/development.md.
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)] [string] $SpeakerHost = $env:DEVICE_IP,
    [string]   $User = "root",
    [int]      $Port = 22,
    [string]   $Binary,
    [string]   $Config,
    [string[]] $SshOpt = @(),      # extra "-o Key=Value" options, repeatable
    [switch]   $ForceConfig,       # overwrite the config already on the speaker
    [switch]   $NoHook,            # do not install the boot hook
    [switch]   $Uninstall,
    [switch]   $KeepConfig         # with -Uninstall: keep bose-bridge.yaml
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if (-not $SpeakerHost) {
    Write-Error "No speaker host. Pass it as the first argument or set `$env:DEVICE_IP."
    exit 2
}

$Root = Split-Path -Parent $PSScriptRoot
# A file from the repo layout, else from next to this script (release-zip layout).
function Resolve-Asset([string]$RepoRel, [string]$FlatName) {
    $a = Join-Path $Root $RepoRel
    if (Test-Path $a) { $a } else { Join-Path $PSScriptRoot $FlatName }
}
if (-not $Binary) { $Binary = Resolve-Asset "dist/bose-bridge-armv7" "bose-bridge-armv7" }
if (-not $Config) { $Config = Resolve-Asset "config/bose-bridge.yaml" "bose-bridge.yaml" }
$RunSh = Resolve-Asset "deploy/run.sh" "run.sh"
$Hook  = Resolve-Asset "deploy/S99bose-bridge" "S99bose-bridge"
$Dest  = "/mnt/nv/bose-bridge"

# ssh-rsa + accept-new: the speaker's old dropbear uses an RSA host key that
# modern OpenSSH disables by default; accept-new adds it without prompting.
$SshArgs = @(
    "-p", "$Port",
    "-o", "HostKeyAlgorithms=+ssh-rsa",
    "-o", "PubkeyAcceptedAlgorithms=+ssh-rsa",
    "-o", "StrictHostKeyChecking=accept-new",
    "-o", "ConnectTimeout=10"
)
foreach ($o in $SshOpt) { $SshArgs += @("-o", $o) }
$SshArgs += "$User@$SpeakerHost"

function Quote([string]$s) {
    if ($s -match '[\s"]') { '"' + ($s -replace '"', '\"') + '"' } else { $s }
}

# Run ssh with the given remote args. $StdinBytes (optional) is piped to the
# remote process's stdin (binary-safe, for uploads and here-scripts). Stdout is
# captured when -Capture, otherwise it streams to the console.
function Invoke-Ssh {
    param([string[]] $RemoteArgs, [byte[]] $StdinBytes, [switch] $Capture)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = "ssh"
    $psi.Arguments = (($SshArgs + $RemoteArgs) | ForEach-Object { Quote $_ }) -join ' '
    $psi.UseShellExecute = $false
    if ($StdinBytes) { $psi.RedirectStandardInput = $true }
    if ($Capture)    { $psi.RedirectStandardOutput = $true }
    $p = [System.Diagnostics.Process]::Start($psi)
    if ($StdinBytes) {
        $p.StandardInput.BaseStream.Write($StdinBytes, 0, $StdinBytes.Length)
        $p.StandardInput.Close()
    }
    $out = if ($Capture) { $p.StandardOutput.ReadToEnd() } else { $null }
    $p.WaitForExit()
    [pscustomobject]@{ Code = $p.ExitCode; Out = $out }
}

# Pipe a local file's raw bytes to `cat > dest` on the speaker (works with
# dropbear; no scp/sftp server needed).
function Send-File([string]$Local, [string]$Remote) {
    $bytes = [System.IO.File]::ReadAllBytes($Local)
    $r = Invoke-Ssh -RemoteArgs @("cat > '$Remote'") -StdinBytes $bytes
    if ($r.Code -ne 0) { throw "upload failed ($Remote): ssh exit $($r.Code)" }
}

# Run a POSIX sh script on the speaker, with $VarLine prepended (variable
# assignments). Forces LF line endings so busybox sh is happy.
function Invoke-RemoteScript([string]$VarLine, [string]$Body) {
    $full = ($VarLine + "`n" + $Body) -replace "`r`n", "`n"
    $bytes = [System.Text.Encoding]::ASCII.GetBytes($full)
    $r = Invoke-Ssh -RemoteArgs @("sh", "-s") -StdinBytes $bytes
    if ($r.Code -ne 0) { throw "remote script failed: ssh/sh exit $($r.Code)" }
}

# Shared remote helpers: make rootfs writable only while needed (verbatim from install.sh).
$RwHelpers = @'
REMOUNTED=0
rootfs_rw() {
    if touch /etc/init.d/.bose-bridge-w 2>/dev/null; then
        rm -f /etc/init.d/.bose-bridge-w
    else
        echo "remounting / read-write"
        mount -o remount,rw / || { echo "ERROR: cannot remount / rw"; exit 1; }
        REMOUNTED=1
    fi
}
rootfs_restore() {
    sync
    if [ "$REMOUNTED" = 1 ]; then
        mount -o remount,ro / && echo "remounted / read-only"
        REMOUNTED=0
    fi
}
trap rootfs_restore EXIT
'@

if ($Uninstall) {
    Write-Host "== Uninstalling bose-bridge from $SpeakerHost"
    $body = @'
set -e
[ -f "$DEST/run.sh" ] && sh "$DEST/run.sh" stop || true
if ls /etc/init.d/S99bose-bridge /etc/rc*.d/S99bose-bridge >/dev/null 2>&1; then
    rootfs_rw
    rm -f /etc/init.d/S99bose-bridge /etc/rc*.d/S99bose-bridge
    echo "removed boot hook"
    rootfs_restore
fi
if [ "$KEEP_CONFIG" = 1 ]; then
    for f in "$DEST"/* "$DEST"/.[!.]*; do
        [ -e "$f" ] && [ "${f##*/}" != bose-bridge.yaml ] && rm -rf "$f"
    done
    echo "removed $DEST (kept bose-bridge.yaml)"
else
    rm -rf "$DEST"
    echo "removed $DEST"
fi
rm -rf /tmp/bose-bridge
'@
    $kc = if ($KeepConfig) { 1 } else { 0 }
    Invoke-RemoteScript "DEST=$Dest; KEEP_CONFIG=$kc`n$RwHelpers" $body
    Write-Host "`nDone. Note: the speaker's margeServerUrl/bmxRegistryUrl still point at the bridge."
    exit 0
}

foreach ($f in @($Binary, $Config, $RunSh, $Hook)) {
    if (-not (Test-Path $f)) { Write-Error "missing $f (build first: see docs/development.md)"; exit 1 }
}

Write-Host "== Preflight on $SpeakerHost"
Invoke-RemoteScript "DEST=$Dest" @'
set -e
echo "system: $(uname -srm)"
[ -d /mnt/nv ] || { echo "ERROR: /mnt/nv does not exist"; exit 1; }
mkdir -p "$DEST"
touch "$DEST/.w" && rm -f "$DEST/.w" || { echo "ERROR: $DEST is not writable"; exit 1; }
echo "mount: $(grep ' /mnt/nv ' /proc/mounts || echo '?')"
df -k /mnt/nv | awk 'END { print "free on /mnt/nv: " $(NF-2) " KB" }'
'@

Write-Host "== Uploading"
Send-File $Binary "$Dest/bose-bridge.new"
Send-File $Config "$Dest/bose-bridge.yaml.new"
Send-File $RunSh  "$Dest/run.sh.new"
$installHook = -not $NoHook
if ($installHook) { Send-File $Hook "/tmp/S99bose-bridge.new" }
Write-Host "ok"

Write-Host "== Activating"
$fc = if ($ForceConfig) { 1 } else { 0 }
$hk = if ($installHook) { 1 } else { 0 }
Invoke-RemoteScript "DEST=$Dest; FORCE_CONFIG=$fc; HOOK=$hk`n$RwHelpers" @'
set -e
cd "$DEST"
chmod 755 bose-bridge.new
if ! ver=$(./bose-bridge.new --version 2>&1); then
    echo "ERROR: the binary does not run on this device: $ver"
    echo "       (wrong architecture, or /mnt/nv mounted noexec)"
    rm -f bose-bridge.new bose-bridge.yaml.new run.sh.new
    exit 1
fi
echo "binary: $ver"

if [ -f bose-bridge.yaml ] && [ "$FORCE_CONFIG" != 1 ]; then
    rm -f bose-bridge.yaml.new
    cfg=bose-bridge.yaml
    echo "config: keeping existing bose-bridge.yaml (use -ForceConfig to replace)"
else
    cfg=bose-bridge.yaml.new
fi
if ! ./bose-bridge.new --check -c "$cfg" >/dev/null; then
    echo "ERROR: config is invalid (see above); nothing changed on the speaker"
    rm -f bose-bridge.new run.sh.new bose-bridge.yaml.new
    exit 1
fi
if [ "$cfg" = bose-bridge.yaml.new ]; then
    mv -f bose-bridge.yaml.new bose-bridge.yaml
    echo "config: installed bose-bridge.yaml"
fi

[ -f run.sh ] && sh run.sh stop >/dev/null 2>&1 || true
mv -f bose-bridge.new bose-bridge
mv -f run.sh.new run.sh
chmod 755 run.sh

if [ "$HOOK" = 1 ]; then
    if cmp -s /tmp/S99bose-bridge.new /etc/init.d/S99bose-bridge 2>/dev/null; then
        echo "boot hook: up to date"
    else
        rootfs_rw
        cp /tmp/S99bose-bridge.new /etc/init.d/S99bose-bridge
        chmod 755 /etc/init.d/S99bose-bridge
        for d in /etc/rcS.d /etc/rc5.d; do
            [ -d "$d" ] && ln -sf ../init.d/S99bose-bridge "$d/S99bose-bridge" \
                && echo "boot hook: linked $d/S99bose-bridge"
        done
        rootfs_restore
        echo "boot hook: installed /etc/init.d/S99bose-bridge"
    fi
    rm -f /tmp/S99bose-bridge.new
fi

sh run.sh start
sleep 3
echo
sh run.sh status || true

port=$(sed -n 's/^listen:[^:]*:\([0-9][0-9]*\).*/\1/p' bose-bridge.yaml)
port=${port:-8181}
if command -v wget >/dev/null 2>&1; then
    if wget -q -O - "http://127.0.0.1:$port/healthz" 2>/dev/null | grep -q ok; then
        echo; echo "healthz on port $port: ok"
    else
        echo; echo "WARNING: healthz on port $port did not answer"
    fi
fi
'@

Write-Host "`nInstalled. Useful commands on the speaker:"
Write-Host "  sh $Dest/run.sh status | log [-f] | restart | reset"
Write-Host "  vi $Dest/bose-bridge.yaml   (reloaded automatically)"
