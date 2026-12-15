$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."
$version = (Get-Content package.json -Raw | ConvertFrom-Json).version
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Invalid package version' }
if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -ne "v$version") { throw 'Tag/version mismatch' }
New-Item -ItemType Directory -Force -Path dist-app | Out-Null
Copy-Item src-tauri\target\release\glebus-ai-agent.exe dist-app\GlebusAIAgent.exe -Force
$nsis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
if (!(Test-Path $nsis)) {
    choco install nsis --yes --no-progress
    if ($LASTEXITCODE) { throw 'NSIS install failed' }
}
& $nsis /INPUTCHARSET UTF8 "/DVERSION=$version" installer\Package.nsi
if ($LASTEXITCODE) { throw 'Offline installer build failed' }

# Freeze the online installer at the first release. Later versions reuse the original bytes.
$base = 'v1.3.0'
$setup = 'dist-app\GlebusSetup.exe'
if ("v$version" -eq $base) {
    $csc = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
    & $csc /nologo /codepage:65001 /optimize+ /target:winexe "/out:$setup" /win32icon:src-tauri\icons\icon.ico /win32manifest:installer\Setup.manifest /r:System.Runtime.Serialization.dll /r:System.Windows.Forms.dll /r:System.Drawing.dll installer\Setup.cs
    if ($LASTEXITCODE) { throw 'Bootstrap build failed' }
} else {
    $release = Invoke-RestMethod "https://api.github.com/repos/glebbb5029/Glebus-AI-Agent/releases/tags/$base"
    $asset = $release.assets | Where-Object name -eq 'GlebusSetup.exe'
    if (!$asset.digest) { throw 'Original setup or its checksum is missing' }
    Invoke-WebRequest "https://github.com/glebbb5029/Glebus-AI-Agent/releases/download/$base/GlebusSetup.exe" -OutFile $setup
    if ("sha256:$((Get-FileHash $setup -Algorithm SHA256).Hash)" -ne $asset.digest) { throw 'Bootstrap hash mismatch' }
}
Get-FileHash $setup, 'dist-app\GlebusAI-Agent-Offline.exe' -Algorithm SHA256
