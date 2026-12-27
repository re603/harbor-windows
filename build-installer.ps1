# Builds the installer: target\release\bundle\nsis\Harbor_<version>_x64-setup.exe
#
# The compiler normally writes the full paths of source files into the program (they show
# up in error messages). The settings below replace the parts that belong to this machine,
# so the published program does not contain its folder or user names.

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE ".rustup" }
$flags = @(
    "--remap-path-prefix=$cargoHome=cargo",
    "--remap-path-prefix=$rustupHome=rustup",
    "--remap-path-prefix=$PSScriptRoot=harbor"
)
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f

Set-Location $PSScriptRoot
npx --yes "@tauri-apps/cli@2" build
exit $LASTEXITCODE
