# Signs one file in place with SSL.com eSigner through CodeSignTool, for use as the Inno Setup sign
# tool. Credentials come from the environment, so they never appear on the ISCC command line:
#   ES_USERNAME, ES_PASSWORD, ES_TOTP_SECRET, and CREDENTIAL_ID (optional with a single certificate)
#   CODE_SIGN_TOOL_PATH: the extracted CodeSignTool for Windows (it bundles its own Java runtime)
# CodeSignTool timestamps the signature itself. It can report failure only in its output, so the
# script checks the resulting Authenticode signature before returning.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Path
)
$ErrorActionPreference = 'Stop'

foreach ($name in 'ES_USERNAME', 'ES_PASSWORD', 'ES_TOTP_SECRET', 'CODE_SIGN_TOOL_PATH') {
    if (-not [Environment]::GetEnvironmentVariable($name)) { throw "Set $name to sign with eSigner." }
}
$tool = (Resolve-Path -LiteralPath $env:CODE_SIGN_TOOL_PATH).Path
$java = Join-Path $tool 'jdk-11.0.2/bin/java.exe'
$jar = Join-Path $tool 'jar/code_sign_tool-1.3.0.jar'
foreach ($required in $java, $jar) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) { throw "CodeSignTool v1.3.0 is missing $required." }
}
$file = (Resolve-Path -LiteralPath $Path).Path

# CodeSignTool picks the signature type from the file extension and refuses others, but Inno Setup
# hands over the uninstaller as uninst.e32.tmp. Sign a copy named *.exe and put it back afterwards.
$workDir = $null
$target = $file
if ([IO.Path]::GetExtension($file) -ne '.exe') {
    $workDir = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "tsuzuki-esigner-$([guid]::NewGuid())")
    $target = Join-Path $workDir.FullName "$([IO.Path]::GetFileName($file)).exe"
    Copy-Item -LiteralPath $file -Destination $target
}

# Each signature uses a one-time password from the TOTP secret. Wait for a fresh 30-second window
# after the previous signature, so consecutive files never present the same password.
$state = Join-Path ([IO.Path]::GetTempPath()) 'tsuzuki-esigner-last-window'
if (Test-Path -LiteralPath $state) {
    $lastWindow = [long](Get-Content -LiteralPath $state -Raw).Trim()
    $wait = ($lastWindow + 1) * 30 - [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    if ($wait -gt 0) { Start-Sleep -Seconds ($wait + 1) }
}

$arguments = @(
    '-jar', $jar, 'sign'
    "-username=$env:ES_USERNAME"
    "-password=$env:ES_PASSWORD"
    "-totp_secret=$env:ES_TOTP_SECRET"
    "-input_file_path=$target"
    '-override=true'
)
if ($env:CREDENTIAL_ID) { $arguments += "-credential_id=$env:CREDENTIAL_ID" }

try {
    Push-Location -LiteralPath $tool
    try {
        $output = (& $java @arguments 2>&1 | ForEach-Object { "$_" }) -join "`n"
        $exitCode = $LASTEXITCODE
    } finally {
        Pop-Location
        [Math]::Floor([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() / 30) | Set-Content -LiteralPath $state -Encoding ascii
    }
    Write-Host $output.Trim()
    # The same failure markers that SSL.com's eSigner GitHub action looks for.
    if ($exitCode -ne 0 -or $output -cmatch 'Error|Exception|Missing required option|Unmatched argument') {
        throw "eSigner could not sign $file."
    }

    $signature = Get-AuthenticodeSignature -LiteralPath $target
    if ($signature.Status -ne 'Valid' -or -not $signature.TimeStamperCertificate) {
        throw "$file has no valid, timestamped signature after eSigner signing ($($signature.Status))."
    }
    if ($workDir) { Copy-Item -LiteralPath $target -Destination $file -Force }
    Write-Host "Signed $file as $($signature.SignerCertificate.Subject)"
} finally {
    if ($workDir) { Remove-Item -LiteralPath $workDir.FullName -Recurse -Force -ErrorAction SilentlyContinue }
}
