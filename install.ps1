# kamailio-lsp one-command installer for Windows (PowerShell).
#
#   irm https://raw.githubusercontent.com/NormB/kamailio-lsp/main/install.ps1 | iex
#
# Downloads the latest release for this machine, installs the server
# to %LOCALAPPDATA%\kamailio-lsp, and installs the VS Code extension
# into every editor CLI found (code, code-insiders, codium).
$ErrorActionPreference = 'Stop'

$repo = 'NormB/kamailio-lsp'
$arch, $extArch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64', 'arm64' } else { 'x86_64', 'x64' }
$tag = (Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest").tag_name
Write-Host "Installing kamailio-lsp $tag for $arch ..."

$dest = Join-Path $env:LOCALAPPDATA 'kamailio-lsp'
New-Item -ItemType Directory -Force -Path $dest | Out-Null
$zip = Join-Path $env:TEMP 'kamailio-lsp.zip'
Invoke-WebRequest "https://github.com/$repo/releases/download/$tag/kamailio-lsp-$tag-$arch-windows.zip" -OutFile $zip
Expand-Archive -Path $zip -DestinationPath $dest -Force
Remove-Item $zip
Write-Host "Server installed: $dest\kamailio-lsp.exe"
Write-Host "NOTE: the VS Code extension below carries its own copy of the server."
Write-Host "      Add $dest to your PATH for other editors and for"
Write-Host "      'kamailio-lsp check' in a terminal."

# the build for this platform: it carries the server
$ext = "kamailio-lsp-ext-$tag-win32-$extArch.vsix"
$extUrl = "https://github.com/$repo/releases/download/$tag/$ext"
$editors = @('code', 'code-insiders', 'codium' |
    Where-Object { Get-Command $_ -ErrorAction SilentlyContinue })
if ($editors) {
    $vsix = Join-Path $env:TEMP $ext
    try {
        Invoke-WebRequest $extUrl -OutFile $vsix
        foreach ($editor in $editors) {
            & $editor --install-extension $vsix --force | Out-Null
            Write-Host "Extension installed into $editor."
        }
    } finally {
        Remove-Item $vsix -ErrorAction SilentlyContinue
    }
    Write-Host ""
    Write-Host "NOTE: installing from a file means your editor will NOT offer"
    Write-Host "      updates for this extension - a sideloaded VSIX carries no"
    Write-Host "      marketplace metadata. To get updates, either re-run this"
    Write-Host "      script, or install it from the Extensions view instead."
}
if (-not $editors) {
    Write-Host "No editor CLI found. Install the extension by hand:"
    Write-Host "  1. Download: $extUrl"
    Write-Host "  2. In VS Code press Ctrl+Shift+X, click the '...' menu,"
    Write-Host "     choose 'Install from VSIX...' and pick the file."
}
