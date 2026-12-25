$ErrorActionPreference = "Stop"

$Repo = if ($env:S3D3_REPO) { $env:S3D3_REPO } else { "fruitnpasta-studio/sssddd" }
$Version = if ($env:S3D3_VERSION) { $env:S3D3_VERSION } else { "latest" }
$InstallDir = if ($env:S3D3_INSTALL_DIR) { $env:S3D3_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "s3d3\bin" }

$Target = "x86_64-pc-windows-msvc"
$Archive = "s3d3-$Target.zip"
$BaseUrl = if ($Version -eq "latest") {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("s3d3-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "Downloading $Archive from $BaseUrl..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath -UseBasicParsing

    $ExpectedLine = Get-Content $SumsPath | Where-Object { $_ -match "\s$([regex]::Escape($Archive))$" } | Select-Object -First 1
    if (-not $ExpectedLine) {
        throw "Checksum entry for $Archive not found in SHA256SUMS.txt"
    }
    $Expected = ($ExpectedLine -split "\s+")[0].ToLowerInvariant()
    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Expected -ne $Actual) {
        throw "SHA-256 verification failed! expected=$Expected actual=$Actual"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    Copy-Item -Path (Join-Path $TmpDir "s3d3.exe") -Destination (Join-Path $InstallDir "s3d3.exe") -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($UserPath -notlike "*$InstallDir*") {
        $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to your User PATH (restart terminal to pick it up)."
    }

    Write-Host "Installed s3d3 to $(Join-Path $InstallDir 's3d3.exe')"
    Write-Host ""
    Write-Host "Next steps:"
    Write-Host "  s3d3 daemon install --watch --auto-compact"
    Write-Host "  Start-Process http://127.0.0.1:55500/"
} finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
