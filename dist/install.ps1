# Claude Bascule installer for Windows. Installs or updates, for the current user only.
#
#   irm https://github.com/moukrea/ClaudeBascule/releases/latest/download/install.ps1 | iex
#
# Options (environment):
#   CLAUDE_BASCULE_VERSION=1.2.3     a given release instead of the latest
#   CLAUDE_BASCULE_ARCHIVE=path      install from a local archive (development)
#   CLAUDE_BASCULE_NO_LAUNCH=1       do not open the app at the end
#
# Every machine updates by itself with this script, so it never leaves one without its service
# (docs/internals.md, "Updates"): what was downloaded is checked and tried before anything
# changes, the programs it replaces are kept, the service's is replaced in one step, and they come
# back when the new service does not answer, or not for a minute.
#
# Exit codes, when Claude Bascule started it: those of dist/install.sh.

# In a block: a download of this script that was cut runs nothing, and an install run by hand
# leaves nothing in the session.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    # This install's options: what it starts (the service, the window) must not keep them.
    $want = "$env:CLAUDE_BASCULE_VERSION".TrimStart('v')
    $archive = $env:CLAUDE_BASCULE_ARCHIVE
    $noLaunch = [bool]$env:CLAUDE_BASCULE_NO_LAUNCH
    $byApp = [bool]$env:CLAUDE_BASCULE_RELAUNCH      # started by Claude Bascule: its service, or its window
    $asked = [bool]$env:CLAUDE_BASCULE_ASKED         # with it: someone clicked "Update"
    $putBack = [bool]$env:CLAUDE_BASCULE_PUT_BACK    # started by a service that keeps ending
    if ($putBack) { $byApp = $true }
    Remove-Item Env:CLAUDE_BASCULE_*, Env:BASCULE_* -ErrorAction SilentlyContinue
    # Windows PowerShell started from PowerShell 7 (or from a service it started) looks for its
    # modules among those of PowerShell 7, which it cannot load.
    $modules = $env:PSModulePath
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        $env:PSModulePath = "$env:ProgramFiles\WindowsPowerShell\Modules;$env:windir\system32\WindowsPowerShell\v1.0\Modules"
    }

    $repo = 'moukrea/ClaudeBascule'
    $asset = 'claude-bascule-windows-x86_64.zip'
    $hostId = 'io.github.moukrea.claudebascule'
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\ClaudeBascule'
    $state = Join-Path $env:LOCALAPPDATA 'ClaudeBascule'
    $config = Join-Path $env:APPDATA 'ClaudeBascule'
    $app = Join-Path $dir 'bascule-app.exe'          # the service (--service), and the window
    $cli = Join-Path $dir 'bascule.exe'
    $ext = Join-Path $dir 'chrome-extension'
    $work = Join-Path $dir 'install'
    $new = Join-Path $work 'new'
    $prev = Join-Path $dir 'previous'
    $aside = Join-Path $dir 'old'                    # programs replaced while they ran
    $trial = Join-Path $state 'update-trial'
    $badFile = Join-Path $state 'update-bad.txt'
    $run = @{ code = 1; stopped = $false; lock = $null; from = ''; want = $want; why = ''; is = ''; id = '' }

    # ---- small tools -----------------------------------------------------------------------

    function Say($text) { try { Write-Host $text } catch { } }
    function Fail([int]$code, [string]$why) { $run.code = $code; throw $why }

    function Has($path) { [IO.File]::Exists($path) -or [IO.Directory]::Exists($path) }
    function Remove($path) { if (Has $path) { Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue } }

    function WriteText($file, $text) {
        New-Item -ItemType Directory -Force -Path (Split-Path $file) | Out-Null
        [IO.File]::WriteAllText($file, $text, (New-Object Text.UTF8Encoding $false))
    }

    # Run a program for at most $seconds; what it said.
    function Run($exe, $arguments, $seconds) {
        $i = New-Object Diagnostics.ProcessStartInfo $exe, $arguments
        $i.UseShellExecute = $false; $i.CreateNoWindow = $true
        $i.RedirectStandardOutput = $true; $i.RedirectStandardError = $true
        $i.StandardOutputEncoding = $i.StandardErrorEncoding = [Text.Encoding]::UTF8
        try { $p = [Diagnostics.Process]::Start($i) } catch { return @{ code = -1; out = ''; err = $_.Exception.Message } }
        $out = $p.StandardOutput.ReadToEndAsync(); $err = $p.StandardError.ReadToEndAsync()
        if (-not $p.WaitForExit($seconds * 1000)) {
            try { $p.Kill() } catch { }
            return @{ code = -1; out = ''; err = "it did not end in $seconds seconds" }
        }
        return @{ code = $p.ExitCode; out = $out.Result; err = $err.Result }
    }

    function VersionOf($exe) {
        if (-not (Has $exe)) { return '' }
        return (Run $exe '--version' 60).out.Trim() -replace '^bascule ', ''
    }

    function Newer($a, $b) { try { return ([version]$a) -gt ([version]$b) } catch { return $false } }

    function Room([long]$bytes) {
        try { $free = (New-Object IO.DriveInfo ([IO.Path]::GetPathRoot($dir))).AvailableFreeSpace } catch { return }
        if ($free -lt $bytes) { Fail 3 "not enough room on the disk: $([int]($bytes / 1MB)) MB are needed, $([int]($free / 1MB)) MB are free" }
    }

    # On the disk for good: a power cut must not leave a program of zeros in the place of the old one.
    # An antivirus may be reading the file at first.
    function Flush($file) {
        for ($i = 0; $i -lt 20; $i++) {
            try {
                $f = [IO.File]::Open($file, 'Open', 'ReadWrite', 'ReadWrite, Delete')
                try { $f.Flush($true) } finally { $f.Dispose() }
                return
            } catch { Start-Sleep -Milliseconds 250 }
        }
    }

    # ---- the release -----------------------------------------------------------------------

    # Download $url into $to. A line that is cut, or silent for a minute, is tried again, five times.
    function Fetch($url, $to) {
        for ($try = 1; ; $try++) {
            try {
                $q = [Net.HttpWebRequest]::Create($url)
                $q.UserAgent = 'claude-bascule-installer'; $q.Timeout = 30000; $q.ReadWriteTimeout = 60000
                if ($env:HTTPS_PROXY) {
                    $at = [uri]$env:HTTPS_PROXY
                    $q.Proxy = New-Object Net.WebProxy ($at.GetComponents('SchemeAndServer', 'UriEscaped'))
                    if ($at.UserInfo) {
                        $who = $at.UserInfo.Split(':', 2) | ForEach-Object { [uri]::UnescapeDataString($_) }
                        $q.Proxy.Credentials = New-Object Net.NetworkCredential $who[0], "$($who[1])"
                    }
                } elseif ($q.Proxy) { $q.Proxy.Credentials = [Net.CredentialCache]::DefaultCredentials }
                $answer = $q.GetResponse()
                try {
                    $file = [IO.File]::Create($to)
                    try { $answer.GetResponseStream().CopyTo($file); $size = $file.Length } finally { $file.Dispose() }
                    if ($answer.ContentLength -ge 0 -and $size -ne $answer.ContentLength) { throw 'the connection was cut' }
                } finally { $answer.Dispose() }
                return
            } catch {
                $e = $_.Exception
                while ($e.InnerException -and $e -isnot [Net.WebException]) { $e = $e.InnerException }
                if ($e -is [Net.WebException] -and $e.Response -and [int]$e.Response.StatusCode -in 404, 410) { Fail 1 "not found: $url" }
                if ($e.HResult -eq -2147024784) { Fail 3 'the disk is full: the download could not be written' }
                if ($try -ge 5) { Fail 75 "the download failed ($($e.Message)): check the connection and try again" }
                Start-Sleep -Seconds (5 * $try)
            }
        }
    }

    function Sha256($file) {
        $h = [Security.Cryptography.SHA256]::Create(); $f = [IO.File]::OpenRead($file)
        try { return -join ($h.ComputeHash($f) | ForEach-Object { $_.ToString('x2') }) } finally { $f.Dispose(); $h.Dispose() }
    }

    # The archive, checked, unpacked in $new and tried: its programs run here and are the version asked.
    function GetRelease {
        Room 80MB
        New-Item -ItemType Directory -Force -Path $new | Out-Null
        if ($archive) { $zip = (Resolve-Path -LiteralPath $archive).ProviderPath } else {
            $base = if ($run.want) { "https://github.com/$repo/releases/download/v$($run.want)" } else { "https://github.com/$repo/releases/latest/download" }
            Say 'Downloading Claude Bascule...'
            $zip = Join-Path $work $asset
            Fetch "$base/$asset" $zip
            Fetch "$base/SHA256SUMS" (Join-Path $work 'SHA256SUMS')
            $line = [IO.File]::ReadAllLines((Join-Path $work 'SHA256SUMS')) | Where-Object { ($_ -split '\s+')[1] -in $asset, "*$asset" } | Select-Object -First 1
            if (-not $line) { Fail 1 'the release has no checksum for this download' }
            if (($line -split '\s+')[0].ToLower() -ne (Sha256 $zip)) { Fail 1 'the download is corrupted (checksum mismatch)' }
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $z = [IO.Compression.ZipFile]::OpenRead($zip)
        try { $size = ($z.Entries | Measure-Object -Property Length -Sum).Sum } finally { $z.Dispose() }
        # Unpacked, a copy of those in place, and some left for the machine to work.
        Room ($size * 2 + 20MB)
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $new)
        $said = Run (Join-Path $new 'bascule.exe') '--version' 60
        if ($said.code -ne 0) { Fail 1 "this version cannot run here: $($said.err.Trim())" }
        $got = $said.out.Trim() -replace '^bascule ', ''
        if ($run.want -and $got -ne $run.want) { Fail 1 "the archive holds version $got, not $($run.want)" }
        $run.want = $got
        # The service's own program, which versions from before this script do not try by themselves.
        if (Has "$new\install.ps1") {
            $said = Run (Join-Path $new 'bascule-app.exe') '--version' 60
            if ($said.code -ne 0) { Fail 1 "this version cannot run here: bascule-app.exe ended with $($said.code) $($said.err.Trim())" }
        }
        foreach ($f in 'bascule.exe', 'bascule-app.exe') { Flush (Join-Path $new $f) }
    }

    # ---- the service -----------------------------------------------------------------------

    # The processes of the installed app: the service and the window. Those of bascule.exe (the
    # browser's host, the sessions' links) go on with the file they have.
    function Running { @(Get-Process -Name bascule-app -ErrorAction SilentlyContinue | Where-Object { try { $_.Path -eq $app } catch { $false } }) }

    function WindowPid {
        try { $n = [int][IO.File]::ReadAllText((Join-Path $state 'app.pid')).Trim() } catch { return 0 }
        if (Running | Where-Object { $_.Id -eq $n }) { return $n }
        return 0
    }

    # An install is under way (Lock): not believed when nothing has said it for ten minutes.
    function Mark { try { [IO.Directory]::SetLastWriteTime((Join-Path $state 'update-lock'), [DateTime]::Now) } catch { } }

    # The service that someone started as `bascule daemon`: the process that listens where the service's
    # file says. (After a crash, that port may be any other program's.)
    function Holder {
        try {
            $port = ([IO.File]::ReadAllText((Join-Path $state 'control.json')) | ConvertFrom-Json).port
            Get-NetTCPConnection -State Listen -LocalPort $port -ErrorAction Stop | ForEach-Object { Get-Process -Id $_.OwningProcess -ErrorAction Stop } |
                Where-Object { $_.Name -in 'bascule', 'bascule-app' }
        } catch { }
    }

    function StopApp {
        Mark
        $run.stopped = $true
        $holder = @(Holder)
        for ($i = 0; $i -lt 50; $i++) {
            # The oldest first: it may be one that starts the other again.
            $them = @(Running) + @($holder | Where-Object { -not $_.HasExited }) | Sort-Object { try { $_.StartTime } catch { 0 } }
            if (-not $them) { return }
            $them | Stop-Process -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 200
        }
    }

    function StartService {
        # Windows gives a new program the environment of the one that starts it: this script's.
        $keep = $env:PSModulePath; $env:PSModulePath = $null
        try { Start-Process -FilePath $app -ArgumentList '--service' -WindowStyle Hidden } finally { $env:PSModulePath = $keep }
        $run.stopped = $false
    }

    # What the service says it is: its version, and its process (since this script).
    function Answer {
        $said = (Run $cli 'state' 15).out
        $v = [regex]::Match($said, '(?m)^  "version": "([^"]*)"').Groups[1].Value
        $n = [regex]::Match($said, '(?m)^  "pid": (\d+)').Groups[1].Value
        return @{ version = $v; id = $n }
    }

    # The service answers as that version within so many seconds ($run.id: its process, $run.is: the
    # version that answered last). Seconds and looks: a computer put to sleep meanwhile finds the time
    # gone by when it wakes up.
    function Answers($version, $seconds) {
        Mark
        $until = (Get-Date).AddSeconds($seconds)
        for ($looks = 1; ; $looks++) {
            $said = Answer
            $run.is = $said.version; $run.id = $said.id
            if ($said.version -eq $version) { return $true }
            if ((Get-Date) -gt $until -and $looks -ge $seconds / 4) { $run.why = "its service did not answer within $seconds seconds"; return $false }
            if (-not (Running)) {
                # It may be starting still: another look before giving it up.
                Start-Sleep -Seconds 3
                if (-not (Running)) { $run.why = 'its service ends as soon as it starts'; return $false }
            }
            Start-Sleep -Seconds 1
        }
    }

    # The service that answered is still the same one a minute later, and answers.
    function Lasts($version) {
        $first = $run.id
        Start-Sleep -Seconds 60
        if (-not (Answers $version 60)) { return $false }
        if ($run.id -ne $first) { $run.why = 'its service ended within a minute'; return $false }
        return $true
    }

    # ---- what is installed ----------------------------------------------------------------------

    # Move $from in the place of $to in one step: at any moment, a whole program is there. Not
    # possible while $to runs.
    function Replace($from, $to, $tries) {
        for ($i = 1; ; $i++) {
            try {
                if ($PSVersionTable.PSVersion.Major -ge 6) { [IO.File]::Move($from, $to, $true) }
                else {
                    Add-Type -AssemblyName Microsoft.VisualBasic
                    [Microsoft.VisualBasic.FileIO.FileSystem]::MoveFile($from, $to, $true)
                }
                return
            } catch { if ($i -ge $tries) { throw } }
            Start-Sleep -Milliseconds 250
        }
    }

    # The same for a program that may be running: Windows lets it be renamed.
    function Renew($from, $to) {
        try { Replace $from $to 1; return } catch { }
        New-Item -ItemType Directory -Force -Path $aside | Out-Null
        $away = Join-Path $aside "$([guid]::NewGuid()).exe"
        [IO.File]::Move($to, $away)
        try { [IO.File]::Move($from, $to) } catch { [IO.File]::Move($away, $to); throw }
    }

    # The extension's manifest goes last: its version says that the rest is there.
    function PutExtension($from) {
        if (-not (Has "$from\manifest.json")) { return }
        New-Item -ItemType Directory -Force -Path $ext | Out-Null
        Get-ChildItem -LiteralPath $from | Where-Object { $_.Name -ne 'manifest.json' } | Copy-Item -Destination $ext -Recurse -Force
        Copy-Item -LiteralPath (Join-Path $from 'manifest.json') -Destination $ext -Force
    }

    # Put the programs of folder $from in place, the service's first: whatever stops this script, the
    # service that starts at the next logon is a whole one, and it has the rest installed again when the
    # extension's version is not its own.
    function Put($from) {
        StopApp
        Replace (Join-Path $from 'bascule-app.exe') $app 40
        Renew (Join-Path $from 'bascule.exe') $cli
        try { PutExtension (Join-Path $from 'chrome-extension') } catch { Say "The browser extension could not be updated: $_" }
    }

    # What is in place, kept whole until the new version has proved itself.
    function KeepPrevious($was) {
        $kept = Join-Path $prev 'version'
        # The last version tried here did not get that far (its install was cut, its service does not
        # answer), or is the one that is installed again: the one kept then is still the last that worked.
        if ((Has "$trial\trial.json") -and (Has $kept) -and (-not (Has "$trial\placed") -or $was -ne $run.from -or $run.want -eq $run.from)) {
            $run.from = [IO.File]::ReadAllText($kept).Trim()
            return
        }
        if (-not $run.from) { return }
        $copy = Join-Path $work 'kept'
        New-Item -ItemType Directory -Force -Path $copy | Out-Null
        foreach ($f in $cli, $app) { Copy-Item -LiteralPath $f -Destination $copy; Flush (Join-Path $copy (Split-Path $f -Leaf)) }
        if (Has $ext) { Copy-Item -LiteralPath $ext -Destination $copy -Recurse }
        WriteText (Join-Path $copy 'version') $run.from
        Remove $prev
        [IO.Directory]::Move($copy, $prev)
    }

    # From here on, the service of the new version counts its starts, and asks for the previous programs
    # itself when it keeps ending after this script is done (update.rs, `on_start`).
    function BeginTrial {
        Remove $trial
        # Nothing to go back to: a first install, or the same version again.
        if (-not $run.from -or $run.from -eq $run.want) { Remove $prev; return }
        $at = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        WriteText "$trial\trial.json" "{`"version`": `"$($run.want)`", `"from`": `"$($run.from)`", `"at_ms`": $at}`n"
        if (Has "$new\install.ps1") { Copy-Item -LiteralPath "$new\install.ps1" -Destination $trial }
    }

    function Bad { if (Has $badFile) { @([IO.File]::ReadAllLines($badFile) | ForEach-Object { $_.Trim() } | Where-Object { $_ }) } else { @() } }
    function SetBad($list) { WriteText $badFile ((@($list) | ForEach-Object { "$_`n" }) -join '') }

    # Version $v is in place. Those up to 0.18.1 do not keep the note of whose sign-in Claude Code's place
    # holds (vault/moves.rs): left there, it would tell the version that follows them what is no longer true.
    function DropNote($v) { if ($v -ne '0.0.0' -and -not (Newer $v '0.18.1')) { Remove (Join-Path $state 'switch.json') } }

    # The version does not work here ($run.why): the programs of the one before come back, and the service
    # never installs it again on its own. Not $guilty: Windows kept it from being put in place, which says
    # nothing of it. Ends the script.
    function GoBack($guilty = $true) {
        $why = $run.why
        if (-not $run.from -or $run.from -eq $run.want -or -not (Has "$prev\version")) { Fail 6 "Claude Bascule $($run.want) is installed, but $why" }
        Say "Claude Bascule $($run.want): $why. Back to $($run.from)."
        # The new program says it in the person's language, whatever the version that comes back knows.
        $teller = Join-Path $work 'teller.exe'
        New-Item -ItemType Directory -Force -Path $work | Out-Null
        try { Copy-Item -LiteralPath $cli -Destination $teller } catch { }
        # Of no use any more: a full disk needs that room for what comes back.
        foreach ($f in $new, (Join-Path $work 'kept'), (Join-Path $work $asset)) { Remove $f }
        try { Put $prev } catch { Say "$_" }
        Remove $trial
        StartService
        if (-not (Answers $run.from 120)) { Fail 6 "neither Claude Bascule $($run.want) nor $($run.from) works here: $($run.why)" }
        DropNote $run.from
        if (-not $guilty) {
            OpenWindow
            Remove $prev
            Fail 1 "Claude Bascule $($run.want) is not installed: $why"
        }
        # Only now: when neither works, the version is not what is wrong.
        SetBad (@(Bad | Where-Object { $_ -notin $run.want, $run.from }) + $run.want)
        $notify = if ($byApp) { ' --notify' } else { '' }
        Run $teller "setup-step went-back `"$($run.want)`" `"$($run.from)`" `"$why`"$notify" 60 | Out-Null
        OpenWindow
        Remove $prev
        Fail 4 "Claude Bascule $($run.want) does not work here ($why): version $($run.from) is back"
    }

    # ---- around the programs ------------------------------------------------------------------------

    # What starts the service with the session (no console window).
    function SetStart {
        $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
        # An account no program has registered for yet has no such key. New-Item empties one that is there.
        if (-not (Test-Path $key)) { New-Item -Path $key -Force | Out-Null }
        Set-ItemProperty -Path $key -Name 'ClaudeBascule' -Value "`"$app`" --service"
    }

    # The browsers, the Start menu and the PATH: a failure here changes nothing for the service.
    function SetDesktop {
        # The browser extension (Claude Bascule Connector) and its native messaging host. UTF-8: the path
        # of a user folder with an accent must come out as it is.
        $hostJson = Join-Path $dir 'native-host.json'
        WriteText $hostJson (@{ name = $hostId; description = 'Claude Bascule'; path = $cli; type = 'stdio';
            allowed_origins = @('chrome-extension://comipnngbifajjpfbagbmlfgckllcobj/') } | ConvertTo-Json)
        foreach ($b in 'Google\Chrome', 'Chromium', 'BraveSoftware\Brave-Browser', 'Microsoft\Edge', 'Vivaldi') {
            $key = "HKCU:\Software\$b\NativeMessagingHosts\$hostId"
            New-Item -Path $key -Force | Out-Null
            Set-ItemProperty -Path $key -Name '(default)' -Value $hostJson
        }
        # The command line tool on the user's PATH, whose rest stays as it is written: with the names of
        # other variables in it, which [Environment] would give their values.
        $vars = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        $userPath = [string]$vars.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (-not (($userPath -split ';') -contains $dir)) {
            $vars.SetValue('Path', ((@($userPath, $dir) | Where-Object { $_ }) -join ';'), 'ExpandString')
            # Setting a variable, even to nothing, tells the programs that run that the environment changed.
            [Environment]::SetEnvironmentVariable('CB_DIR', $null, 'User')
        }
        # Start menu shortcut.
        $s = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'Claude Bascule.lnk'))
        $s.TargetPath = $app
        $s.WorkingDirectory = $dir
        $s.IconLocation = "$app,0"
        $s.Description = 'Switch Claude Code between your accounts before a usage limit'
        $s.Save()
    }

    # The proxy of the session this was run from, for the service, which only has the one of the logon
    # (proxy.rs reads it when nothing else says it).
    function KeepProxy {
        if ($byApp) { return }
        $file = Join-Path $config 'proxy.env'
        $lines = foreach ($k in 'HTTPS_PROXY', 'ALL_PROXY', 'HTTP_PROXY', 'NO_PROXY', 'NODE_EXTRA_CA_CERTS', 'SSL_CERT_FILE') {
            $v = [Environment]::GetEnvironmentVariable($k)
            if ($v) { "$k=$v" }
        }
        if (@($lines) -match '^(HTTPS|ALL|HTTP)_PROXY=') { WriteText $file ((@($lines) -join "`n") + "`n") }
        # GitHub was reached without one from here.
        elseif (-not $archive) { Remove $file }
    }

    # Open the window on the version in place: again when it was open, or as asked. Again, it is told so:
    # it comes back as it was, minimised or not, and takes the keyboard from nobody.
    function OpenWindow {
        if ($byApp) { if (-not $run.shown) { return } } elseif ($noLaunch) { return }
        if (WindowPid) { return }
        $keep = $env:PSModulePath; $env:PSModulePath = $null
        $how = if ($byApp) { @{ ArgumentList = '--after-update' } } else { @{} }
        try { Start-Process -FilePath $app @how } catch { Say "$_" } finally { $env:PSModulePath = $keep }
    }

    # This session's Claude Code keeps its files elsewhere than in the user's .claude, which the service
    # cannot see. `bascule status` compares the two folders, takes this one when nobody is signed in to the
    # other, and says so (then fails when there is no account yet). The service ends to start again there:
    # only once it is no longer watched, and where nothing else does it, it is started from here.
    function TellFolder {
        $folder = $env:CLAUDE_CONFIG_DIR
        if ($byApp -or -not $folder) { return }
        (Run $cli 'status' 60).err -split '\r?\n' | Where-Object { $_.Contains($folder) } | ForEach-Object { Say $_ }
        if (Answers $run.want 60) { return }
        StartService
        if (-not (Answers $run.want 60)) { Say "Claude Bascule $($run.want) is installed, but $($run.why)" }
    }

    # ---- the install -----------------------------------------------------------------------------------

    # One installer at a time: the service's, the window's, one run by hand. The open file is the lock:
    # it ends with this process. The folder, with this process's number, also says that an install is
    # under way (update.rs, `installer_runs`) to those who would start a service they find stopped.
    function Lock {
        $folder = Join-Path $state 'update-lock'
        New-Item -ItemType Directory -Force -Path $folder | Out-Null
        for ($i = 0; ; $i++) {
            try { $run.lock = [IO.File]::Open((Join-Path $folder 'held'), 'OpenOrCreate', 'ReadWrite', 'None'); break } catch {
                if ($i -eq 3) { Say 'Another install is running: waiting for its end...' }
                if ($i -ge 600) { Fail 1 'another install is still running' }
            }
            Start-Sleep -Seconds 1
        }
        WriteText (Join-Path $folder 'pid') "$PID`n"
    }

    function Main {
        New-Item -ItemType Directory -Force -Path $state, $dir | Out-Null
        Lock
        # What an install that was cut left, and the programs replaced while they ran.
        Remove $work
        if (Has $aside) { Get-ChildItem -LiteralPath $aside | Remove-Item -Force -ErrorAction SilentlyContinue }
        # Until the next logon the service keeps the environment it is started with: the PATH a program
        # gets at logon, with what this session adds to it.
        $all = @([Environment]::GetEnvironmentVariable('Path', 'Machine'), [Environment]::GetEnvironmentVariable('Path', 'User'), $env:Path) -join ';'
        $env:Path = ($all -split ';' | Where-Object { $_ } | Select-Object -Unique) -join ';'
        $run.shown = [bool](WindowPid)

        if ($putBack) {
            $t = [IO.File]::ReadAllText("$trial\trial.json") | ConvertFrom-Json
            $run.want = $t.version
            $run.from = if (Has "$prev\version") { [IO.File]::ReadAllText("$prev\version").Trim() } else { '' }
            $run.why = 'its service keeps ending'
            GoBack
        }
        $leaving = VersionOf $cli
        # The "Update" button up to 0.18.1 names no version, and passes on the one its window was installed
        # with: it means the latest.
        $click = $asked
        if ($byApp -and -not $archive -and -not ($run.want -and (Newer $run.want $leaving))) { $run.want = ''; $click = $true }
        if ($byApp -and -not $click -and (Bad) -contains $run.want) {
            Fail 5 "Claude Bascule $($run.want) did not work on this computer: it is not installed again on its own"
        }
        # A service without its command line, or the other way round: nothing whole to come back to.
        $run.from = if (Has $app) { $leaving } else { '' }
        # An installer that a stalled network held for long: a newer version came meanwhile.
        if ($byApp -and $run.want -and (Newer $leaving $run.want)) { Fail 1 "Claude Bascule $leaving is already installed, newer than $($run.want)" }

        GetRelease
        KeepProxy
        if (-not (Get-Command claude -ErrorAction SilentlyContinue)) {
            Say 'Claude Code (claude) was not found on this machine: install it first, Claude Bascule switches its account.'
        }
        $was = (Answer).version
        KeepPrevious $was
        BeginTrial
        $knows = Has "$new\install.ps1"

        try { Put $new } catch { $run.why = "its programs could not be put in place ($_)"; GoBack $false }
        if (Has $trial) { WriteText "$trial\placed" '' }
        try { SetStart } catch { Say "The service could not be set to start with the session: $_" }
        if (-not $byApp -or $click) {
            $list = @(Bad | Where-Object { $_ -ne $run.want })
            # Going back by hand holds: the version left is not installed again by itself.
            if ($run.want -ne '0.0.0' -and (Newer $leaving $run.want)) { $list = @($list | Where-Object { $_ -ne $leaving }) + $leaving }
            SetBad $list
        }
        StartService
        if (-not (Answers $run.want 120)) {
            # The service from before has kept the place, whatever starts it: that says nothing of this version.
            if ($was -and $was -ne $run.want -and $run.is -eq $was) { $run.why = "the service of version $was could not be ended"; GoBack $false }
            GoBack
        }
        DropNote $run.want
        try { SetDesktop } catch { Say "The Start menu, the PATH or the browsers' files could not be written: $_" }
        OpenWindow
        Say "Claude Bascule $($run.want) answers. Making sure that it stays (a minute)..."
        if (-not (Lasts $run.want)) { $run.shown = [bool](WindowPid); GoBack }

        # A version from before this script does not follow its trial: it has passed it.
        if (-not $knows) { Remove $trial; Remove $prev }
        # The window needs the WebView2 runtime, which some editions of Windows come without.
        $id = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
        $there = 'HKLM:\SOFTWARE\WOW6432Node', 'HKLM:\SOFTWARE', 'HKCU:\Software' | Where-Object { (Get-ItemProperty -Path "$_\Microsoft\EdgeUpdate\Clients\$id" -ErrorAction SilentlyContinue).pv }
        if (-not $there) { Say 'The window needs the WebView2 runtime: https://developer.microsoft.com/microsoft-edge/webview2/' }
        TellFolder
        Say 'Claude Bascule is installed.'
    }

    $failed = $null
    try { Main; $run.code = 0 } catch {
        $failed = $_
        for ($e = $_.Exception; $e; $e = $e.InnerException) { if ($e.HResult -eq -2147024784 -and $run.code -eq 1) { $run.code = 3 } } # the disk is full
    }
    # Whatever happened, the service that is in place runs.
    if ($run.stopped -and (Has $app) -and -not (Running)) { try { StartService } catch { } }
    if ($run.lock) {
        Remove $work
        $run.lock.Dispose()
        Remove (Join-Path $state 'update-lock')
    }
    $env:PSModulePath = $modules
    if ($byApp) {
        # The reason comes last in the output: the service shows it.
        if ($failed) { Say "Error: $($failed.Exception.Message)" }
        try { WriteText (Join-Path $state 'update.exit') "$($run.code)`n" } catch { }
        exit $run.code
    }
    if ($failed) { throw $failed }
}
