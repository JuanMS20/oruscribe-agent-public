param(
    [string]$Edge = '',
    [int]$EsperaSegundos = 90
)

$ErrorActionPreference = 'Stop'

if (-not $Edge) {
    $candidatos = @(
        'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
        'C:\Program Files\Microsoft\Edge\Application\msedge.exe',
        'C:\Program Files\Google\Chrome\Application\chrome.exe'
    )
    $Edge = $candidatos | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
}
if (-not $Edge) {
    Write-Error 'no encontré Edge ni Chrome para la prueba autenticada'
    exit 2
}

$node = Get-Command node -ErrorAction SilentlyContinue
if (-not $node) {
    Write-Error 'node no está en PATH'
    exit 2
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    & cargo test -p orus-api --test integracion --no-run
    if ($LASTEXITCODE -ne 0) {
        Write-Error 'no compiló el arnés autenticado'
        exit 1
    }
} finally {
    Pop-Location
}

$temporales = Join-Path $env:TEMP ("oru-ui-auth-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $temporales | Out-Null
$carpeta = Join-Path $temporales 'carpeta'
New-Item -ItemType Directory -Path $carpeta | Out-Null
$log = Join-Path $temporales 'test.log'
$parar = Join-Path $temporales 'parar'
$prueba = $null
$codigo = 0

$env:ORUSCRIBE_DATA_DIR = Join-Path $temporales 'datos'
$env:ORUSCRIBE_ALLOW_FILE_SECRETS = '1'
$env:ORUSCRIBE_UI_PARAR = $parar

try {
    $prueba = Start-Process -FilePath 'cargo' -PassThru `
        -ArgumentList @('test', '-p', 'orus-api', '--test', 'integracion', '--', '--ignored', '--nocapture', 'ui_autenticada::') `
        -RedirectStandardOutput $log -RedirectStandardError (Join-Path $temporales 'test.err')

    $url = $null
    $limite = (Get-Date).AddSeconds($EsperaSegundos)
    while ((Get-Date) -lt $limite) {
        if ($prueba.HasExited) { break }
        if (Test-Path -LiteralPath $log) {
            $m = Select-String -Path $log -Pattern 'URL=(http://\S+)' | Select-Object -First 1
            if ($m) { $url = $m.Matches[0].Groups[1].Value; break }
        }
        Start-Sleep -Milliseconds 250
    }
    if (-not $url) {
        Write-Host 'FALLO: el arnés autenticado no publicó su URL' -ForegroundColor Red
        Get-Content -LiteralPath $log, (Join-Path $temporales 'test.err') -ErrorAction SilentlyContinue
        $codigo = 1
    } else {
        $cdp = Get-Random -Minimum 9300 -Maximum 9399
        & node (Join-Path $PSScriptRoot 'smoke-ui-auth.mjs') $url $Edge $cdp $carpeta
        $codigo = $LASTEXITCODE
    }
}
finally {
    New-Item -ItemType File -Path $parar -Force | Out-Null
    if ($prueba -and -not $prueba.HasExited) {
        $prueba | Wait-Process -Timeout 20 -ErrorAction SilentlyContinue
        if (-not $prueba.HasExited) { Stop-Process -Id $prueba.Id -Force }
    }
    Remove-Item Env:ORUSCRIBE_DATA_DIR, Env:ORUSCRIBE_ALLOW_FILE_SECRETS, Env:ORUSCRIBE_UI_PARAR -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $temporales -Recurse -Force -ErrorAction SilentlyContinue
}
exit $codigo
