$ErrorActionPreference = "Stop"

$BinDir = Join-Path $PSScriptRoot "..\src-tauri\binaries"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

Write-Host "[1/2] 下载 Mihomo Windows x64..." -ForegroundColor Cyan
$mihomoRelease = Invoke-RestMethod -Uri "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest" -Headers @{ "User-Agent" = "Nexus-Proxy-Setup" }
$mihomoAsset = $mihomoRelease.assets | Where-Object { $_.name -match "^mihomo-windows-amd64-v.*\.zip$" -and $_.name -notmatch "compatible|go120" } | Select-Object -First 1
if (-not $mihomoAsset) {
    $mihomoAsset = $mihomoRelease.assets | Where-Object { $_.name -match "^mihomo-windows-amd64-compatible-v.*\.zip$" } | Select-Object -First 1
}
if (-not $mihomoAsset) {
    throw "未找到 Mihomo Windows x64 发布包，请手动放入 src-tauri/binaries/mihomo.exe"
}

$mihomoZip = Join-Path $env:TEMP "mihomo.zip"
$mihomoTmp = Join-Path $env:TEMP "mihomo_extract"
Invoke-WebRequest -Uri $mihomoAsset.browser_download_url -OutFile $mihomoZip
if (Test-Path $mihomoTmp) { Remove-Item -Recurse -Force $mihomoTmp }
Expand-Archive -Path $mihomoZip -DestinationPath $mihomoTmp -Force
$mihomoExe = Get-ChildItem -Path $mihomoTmp -Filter "*.exe" -Recurse | Select-Object -First 1
Copy-Item -Path $mihomoExe.FullName -Destination (Join-Path $BinDir "mihomo.exe") -Force
Write-Host "  Mihomo 就绪: $($mihomoRelease.tag_name)" -ForegroundColor Green

Write-Host "[2/2] 下载 ProxyBridge Windows 组件..." -ForegroundColor Cyan
try {
    $pbRelease = Invoke-RestMethod -Uri "https://api.github.com/repos/InterceptSuite/ProxyBridge/releases/latest" -Headers @{ "User-Agent" = "Nexus-Proxy-Setup" }
    $pbAsset = $pbRelease.assets | Where-Object { $_.name -match "Windows|win.*\.zip$" } | Select-Object -First 1
    if ($pbAsset) {
        $pbZip = Join-Path $env:TEMP "proxybridge.zip"
        $pbTmp = Join-Path $env:TEMP "proxybridge_extract"
        Invoke-WebRequest -Uri $pbAsset.browser_download_url -OutFile $pbZip
        if (Test-Path $pbTmp) { Remove-Item -Recurse -Force $pbTmp }
        Expand-Archive -Path $pbZip -DestinationPath $pbTmp -Force
        Copy-Item -Path (Join-Path $pbTmp "*") -Destination (Join-Path $BinDir "proxybridge") -Recurse -Force
        Write-Host "  ProxyBridge 就绪: $($pbRelease.tag_name)" -ForegroundColor Green
    }
} catch {
    Write-Warning "ProxyBridge 下载跳过: $_"
}
