# Installs or updates playproof in ~\playproof (or $env:PLAYPROOF_HOME). Keeps your extensions\ and tools\.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$target = if ($env:PLAYPROOF_HOME) { $env:PLAYPROOF_HOME } else { Join-Path $HOME 'playproof' }
# PowerShell would take these for a pattern, which can also mean other folders.
if ("$target$([IO.Path]::GetTempPath())" -match '[\[\]*?`]') { throw 'playproof cannot be installed in a folder whose name has one of [ ] * ? `. Set PLAYPROOF_HOME to another folder.' }
$from = if ($env:PLAYPROOF_RELEASE) { $env:PLAYPROOF_RELEASE } else { 'https://github.com/CaminoPresley/playproof/releases/latest/download' }
$zip = 'playproof-windows-x64.zip'
# Never write into a folder that holds something else, such as a clone of the source or a shared `bin`.
$program = Join-Path $target 'bin\playproof.exe'
if ((Test-Path $target) -and (Get-ChildItem $target -Force) -and (-not (Test-Path "$target\.playproof") -or (Test-Path "$target\.git"))) {
    throw "$target already holds something that is not an installed playproof. Set PLAYPROOF_HOME to another folder."
}
# Windows cannot replace a running program, and half an update is worse than none.
if (Get-Process playproof -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $program }) {
    throw 'playproof is running, perhaps as an MCP server of your agent. Close it, then run this again.'
}
$work = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null
try {
    Write-Host 'Downloading playproof for windows-x64'
    Invoke-WebRequest "$from/$zip" -OutFile "$work\$zip" -UseBasicParsing
    Invoke-WebRequest "$from/SHA256SUMS" -OutFile "$work\SHA256SUMS" -UseBasicParsing
    $line = Get-Content "$work\SHA256SUMS" | Where-Object { $_ -match " \*?$([regex]::Escape($zip))$" }
    $wanted = ($line -split '\s+')[0]
    if (-not $wanted -or (Get-FileHash "$work\$zip" -Algorithm SHA256).Hash -ne $wanted) {
        throw 'The download does not match its checksum. Nothing was installed.'
    }
    Expand-Archive "$work\$zip" $work
    New-Item -ItemType Directory -Force $target, "$target\extensions" | Out-Null
    Copy-Item "$work\playproof\.playproof" $target -Force
    foreach ($item in Get-ChildItem "$work\playproof") {
        if ($item.Name -eq 'extensions') {
            Copy-Item "$($item.FullName)\README.md" "$target\extensions\" -Force
        } else {
            $old = Join-Path $target $item.Name
            if (Test-Path $old) { Remove-Item $old -Recurse -Force }
            Move-Item $item.FullName $old
        }
    }
    & "$target\bin\playproof.exe" --version
    if ($LASTEXITCODE -ne 0) { throw "playproof was copied to $target, but it does not run on this computer." }
    Write-Host "Installed in $target. Tell your agent: read $target\AGENTS.md"
} finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
