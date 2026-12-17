[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $InnoCompiler,
    [Parameter(Mandatory)][string] $WebViewBootstrapper,
    [string] $OutputDirectory,
    [string] $SignCommand
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$compiler = (Resolve-Path -LiteralPath $InnoCompiler).Path
$bootstrapper = (Resolve-Path -LiteralPath $WebViewBootstrapper).Path

$signature = Get-AuthenticodeSignature -LiteralPath $bootstrapper
if ($signature.Status -ne 'Valid' -or
    $signature.SignerCertificate.GetNameInfo([Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false) -ne 'Microsoft Corporation') {
    throw 'Provide an official, Microsoft-signed WebView2 Evergreen Bootstrapper.'
}
if (-not $OutputDirectory) {
    $OutputDirectory = Join-Path $root 'target/installer'
}
$OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)

Push-Location -LiteralPath $root
try {
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not read Cargo metadata.' }
    $version = ($metadata.packages | Where-Object name -eq 'tsuzuki-windows').version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Windows installer requires a numeric Cargo version.' }

    $target = 'x86_64-pc-windows-msvc'
    cargo build --locked --release --target $target -p tsuzuki-windows --bins
    if ($LASTEXITCODE -ne 0) { throw 'Could not build Tsuzuki.' }

    $binaryDir = Join-Path $metadata.target_directory "$target/release"
    $settings = @(
        "/DAppVersion=$version"
        "/DBinaryDir=$binaryDir"
        "/DWebViewBootstrapper=$bootstrapper"
        "/DOutputDir=$OutputDirectory"
    )
    if ($SignCommand) {
        $settings += '/DSigning'
        $settings += "/STsuzuki=$SignCommand"
    }
    & $compiler @settings (Join-Path $PSScriptRoot 'tsuzuki.iss')
    if ($LASTEXITCODE -ne 0) { throw 'The Inno Setup build failed.' }

    $name = "Tsuzuki-Setup-$version-x64.exe"
    $output = Join-Path $OutputDirectory $name
    $hash = (Get-FileHash -LiteralPath $output -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $name" | Set-Content -LiteralPath "$output.sha256" -Encoding ascii
    Get-Item -LiteralPath $output, "$output.sha256"
} finally {
    Pop-Location
}
