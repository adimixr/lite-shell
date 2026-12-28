<#
Builds everything into dist\: the program, its DLL and a zip with a checksum.
Needs Rust and the Visual Studio C++ build tools with a Windows 11 SDK.
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location $root

function Invoke-Cargo {
    # Keep the builder's folder names out of the programs.
    $home_dir = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
    $flags = @("--remap-path-prefix=$home_dir=cargo", "--remap-path-prefix=$root=lite-shell") |
        ForEach-Object { "'" + $_ + "'" }
    $config = "target.'cfg(windows)'.rustflags=[$($flags -join ',')]"
    cargo --config $config @args
    if ($LASTEXITCODE) { throw "cargo $args failed" }
}

# The DLL runs inside Explorer and needs its own profile: see Cargo.toml.
Invoke-Cargo build --locked --profile release-tap -p taskbar-tap
Invoke-Cargo build --locked --release -p lite-shell

$version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages |
    Where-Object name -eq 'lite-shell' | ForEach-Object version
$name = "lite-shell-$version-x64"
$dist = Join-Path $root 'dist'
$folder = Join-Path $dist $name
New-Item -ItemType Directory -Force $folder | Out-Null
Copy-Item 'target\release\lite-shell.exe', 'target\release-tap\taskbar_tap.dll', 'README.md', 'LICENSE', 'THIRD-PARTY.md' $folder -Force
$zip = Join-Path $dist "$name.zip"
Compress-Archive -Path $folder -DestinationPath $zip -Force
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip`n")
Write-Host "$zip`n$hash"
