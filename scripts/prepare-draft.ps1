# GitHub Actions only. Does not publish the draft or change signing keys.
$ErrorActionPreference = 'Stop'
$tag = $env:GITHUB_REF_NAME
$repo = $env:GITHUB_REPOSITORY
if ($tag -notmatch '^v\d+\.\d+\.\d+$' -or -not $repo) { throw 'Expected a version tag and GitHub repository.' }
function Invoke-Gh([string[]]$Arguments) {
    $result = & gh @Arguments
    if ($LASTEXITCODE -ne 0) { throw "GitHub CLI failed: $($Arguments -join ' ')" }
    return $result
}
$release = (Invoke-Gh @('release','view',$tag,'--repo',$repo,'--json','assets,isDraft') | Out-String) | ConvertFrom-Json
if (-not $release.isDraft) { throw 'Refusing to modify a published release.' }
$exe = @($release.assets | Where-Object { $_.name -like '*.exe' })
$msi = @($release.assets | Where-Object { $_.name -like '*.msi' })
if ($exe.Count -ne 1 -or $msi.Count -ne 1) { throw 'Expected exactly one EXE and one MSI asset.' }
$work = Join-Path $env:RUNNER_TEMP 'konkan-release-check'
New-Item -ItemType Directory -Path $work -Force | Out-Null
foreach ($asset in @($exe[0], $msi[0])) {
    Invoke-Gh @('release','download',$tag,'--repo',$repo,'--pattern',$asset.name,'--dir',$work,'--clobber') | Out-Host
}
Invoke-Gh @('release','download',$tag,'--repo',$repo,'--pattern','latest.json','--dir',$work,'--clobber') | Out-Host
$manifestPath = Join-Path $work 'latest.json'
$manifest = Get-Content $manifestPath -Raw | ConvertFrom-Json
if ($manifest.version -ne $tag.Substring(1)) { throw 'Updater manifest version mismatch.' }
$platforms = @($manifest.platforms.PSObject.Properties)
if (-not ($platforms | Where-Object { $_.Name -like 'windows-x86_64*' })) { throw 'Windows updater platform missing.' }
foreach ($platform in $platforms) {
    $entry = $platform.Value
    if (-not $entry.signature -or -not $entry.url) { throw "Missing updater signature or URL: $($platform.Name)" }
    $uri = [uri]$entry.url
    $leaf = [uri]::UnescapeDataString($uri.Segments[-1])
    # Preserve the actual installer referenced by each signature; never substitute MSI for EXE or vice versa.
    $matchingAssets = @($release.assets | Where-Object { $_.apiUrl -eq $entry.url -or $_.url -eq $entry.url -or $_.name -eq $leaf })
    if ($matchingAssets.Count -ne 1 -or $matchingAssets[0].name -notmatch '\.(exe|msi)$') { throw "Cannot match updater URL to a unique installer: $($platform.Name)" }
    $assetName = [uri]::EscapeDataString($matchingAssets[0].name)
    $entry.url = "https://github.com/$repo/releases/download/$tag/$assetName"
}
$manifest | ConvertTo-Json -Depth 20 | Set-Content $manifestPath -Encoding utf8
$checksums = @($exe[0],$msi[0]) | ForEach-Object {
    $hash = (Get-FileHash (Join-Path $work $_.name) -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $($_.name)"
}
$checksumPath = Join-Path $work 'SHA256SUMS.txt'
$checksums | Set-Content $checksumPath -Encoding utf8
$notesPath = Join-Path $work 'release-notes.md'
$notes = @"
## Konkan Archiver $tag

- Explorer-style archive workspace, selection and native Windows drag-out.
- RAR4/RAR5 and WIM browsing and extraction (supported unencrypted RAR variants; WIM read-only).
- ZIP and 7z compression improvements, new application and archive icons, local file-type icons and ZIP image thumbnails.
- Extraction safety improvements and local privacy notice.

### Installation

Choose one installer: ``$($exe[0].name)`` (standard setup) or ``$($msi[0].name)`` (Windows Installer). Do not install both simultaneously.

SHA-256 checksums are in SHA256SUMS.txt. Third-party notices are included in the installer resources. See the source README and THIRD_PARTY.md for limitations and dependency disclosures.

Konkan is designed for local archive processing, with user-initiated updates only. Windows, WebView2 and external applications have their own network behavior.

**Release owner:** review native Windows tests, license notices, installer signing, updater compatibility and website changes before publishing this draft.
"@
$notes | Set-Content $notesPath -Encoding utf8
Invoke-Gh @('release','upload',$tag,$manifestPath,$checksumPath,'--repo',$repo,'--clobber') | Out-Host
Invoke-Gh @('release','edit',$tag,'--repo',$repo,'--notes-file',$notesPath) | Out-Host
Write-Host 'Draft prepared. No public release has been published.'
