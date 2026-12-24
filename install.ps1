# Installs the latest silkprint for the current user.
#
#   irm https://raw.githubusercontent.com/hyperb1iss/silkprint/main/install.ps1 | iex
#
# $env:INSTALL_DIR picks the folder, $env:VERSION another release (v0.1.0, say).

& {
    Set-StrictMode -Version Latest
    $ErrorActionPreference = "Stop"
    # The progress bar makes downloads many times slower in Windows PowerShell.
    $ProgressPreference = "SilentlyContinue"

    $repo = "hyperb1iss/silkprint"
    $name = "silkprint-windows-amd64"
    $to = if ($env:INSTALL_DIR) { $env:INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "silkprint\bin" }
    $from = if ($env:VERSION) { "download/$env:VERSION" } else { "latest/download" }
    $from = "https://github.com/$repo/releases/$from"

    $folder = Join-Path ([IO.Path]::GetTempPath()) ("silkprint-" + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $folder | Out-Null
    try {
        Write-Host ":: Downloading $name.zip" -ForegroundColor Cyan
        $zip = Join-Path $folder "$name.zip"
        $sums = Join-Path $folder "SHA256SUMS"
        Invoke-WebRequest -UseBasicParsing "$from/$name.zip" -OutFile $zip
        Invoke-WebRequest -UseBasicParsing "$from/SHA256SUMS" -OutFile $sums

        $line = Get-Content $sums | Where-Object { $_ -match "\s\*?$([regex]::Escape("$name.zip"))$" }
        if (-not $line -or ($line -split "\s+")[0] -ne (Get-FileHash $zip -Algorithm SHA256).Hash) {
            throw "The download is damaged: its checksum is wrong."
        }

        Expand-Archive $zip $folder
        New-Item -ItemType Directory -Force -Path $to | Out-Null
        Copy-Item -Force (Join-Path $folder "$name\*.exe") $to
    }
    finally {
        Remove-Item -Recurse -Force $folder
    }
    $version = & (Join-Path $to "silkprint.exe") --version
    if ($LASTEXITCODE) { throw "It is in $to, but doesn't start." }
    Write-Host ":: Installed $version in $to" -ForegroundColor Green

    $path = [Environment]::GetEnvironmentVariable("Path", "User")
    if (($path -split ";") -notcontains $to) {
        [Environment]::SetEnvironmentVariable("Path", (@($path, $to) | Where-Object { $_ }) -join ";", "User")
        Write-Host ":: Added it to your PATH. Open a new terminal to use it." -ForegroundColor Yellow
    }
    Write-Host ":: Try: silkprint README.md" -ForegroundColor Cyan
    Write-Host "   (sp is short for it, but PowerShell has an alias of that name. To use ours, put"
    Write-Host "   'Remove-Item Alias:sp -Force' in your profile.)"
}
