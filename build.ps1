# Build ps5-inputd.elf (PS5 Rust no_std payload) and Linux MCP binary via Docker.
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

$sdkRef = (Get-Content (Join-Path $root 'docker\sdk.ref') -Raw).Trim()
$cacheDir = Join-Path $root '.cache'
$sdkTar = Join-Path $cacheDir 'sdk.tar'
$sdkStamp = Join-Path $cacheDir 'sdk.ref.stamp'

New-Item -ItemType Directory -Force -Path $cacheDir | Out-Null

$needFetch = $true
if ((Test-Path $sdkTar) -and (Test-Path $sdkStamp)) {
    if (((Get-Content $sdkStamp -Raw).Trim()) -eq $sdkRef) {
        $needFetch = $false
    }
}

if ($needFetch) {
    $localSdk = 'C:\Dev\PS5_PayloadSDK'
    if ((Test-Path (Join-Path $localSdk '.git'))) {
        Write-Host "==> Exporting PS5_PayloadSDK ($sdkRef) from $localSdk"
        git -C $localSdk archive --format=tar -o $sdkTar $sdkRef
        if ($LASTEXITCODE -ne 0) {
            throw "Failed to archive $sdkRef from $localSdk"
        }
    } else {
        Write-Host "==> Fetching PS5_PayloadSDK ($sdkRef) from GitHub"
        $tmpRepo = Join-Path $env:TEMP "ps5-payload-sdk-$sdkRef"
        if (Test-Path $tmpRepo) { Remove-Item -Recurse -Force $tmpRepo }
        git init -q $tmpRepo
        git -C $tmpRepo fetch -q --depth 1 https://github.com/renan-marcel/PS5_PayloadSDK.git $sdkRef
        git -C $tmpRepo archive --format=tar -o $sdkTar $sdkRef
        Remove-Item -Recurse -Force $tmpRepo
    }
    Set-Content -NoNewline -Path $sdkStamp -Value $sdkRef
}

$outDir = Join-Path $root 'out'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

Write-Host "==> Running Docker build (tests + clippy + ps5-inputd.elf)"
docker build --progress=plain --target out --output "type=local,dest=$outDir" -f docker/Dockerfile .
if ($LASTEXITCODE -ne 0) {
    throw "Docker build failed with exit code $LASTEXITCODE"
}

Write-Host "==> Build artifacts in $outDir"
Get-ChildItem $outDir | Format-Table Name, Length
