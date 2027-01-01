# Builds one extension: .\build-extension.ps1 <name>
# Rust becomes a real program in extensions\<name>\bin. Scripts are only checked for errors.
param([Parameter(Mandatory = $true, Position = 0)][string]$Name)

# A release has bin. In a checkout of the source the program is in target.
foreach ($folder in "bin", "target/release", "target/debug") {
    foreach ($file in "playproof.exe", "playproof") {
        $program = Join-Path (Join-Path $PSScriptRoot $folder) $file
        if (Test-Path -PathType Leaf $program) {
            $before = $env:PLAYPROOF_HOME
            $env:PLAYPROOF_HOME = $PSScriptRoot
            try { & $program ext build $Name } finally { $env:PLAYPROOF_HOME = $before }
            exit $LASTEXITCODE
        }
    }
}
[Console]::Error.WriteLine("error: bin\playproof.exe is missing. Unpack the whole release, or run cargo build --release first")
exit 2
