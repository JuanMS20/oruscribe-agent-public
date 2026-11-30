param(
    [string]$Bin = 'target\debug\orus-server.exe',
    [string]$Edge = '',
    [int]$EsperaSegundos = 30
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $Bin)) {
    Write-Error "no existe el binario: $Bin"
    exit 2
}

if (-not $Edge) {
    $candidatos = @(
        'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe',
        'C:\Program Files\Microsoft\Edge\Application\msedge.exe',
        'C:\Program Files\Google\Chrome\Application\chrome.exe'
    )
    $Edge = $candidatos | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
}
if (-not $Edge) {
    Write-Error 'no encontré Edge ni Chrome para la prueba de pintado'
    exit 2
}

$node = Get-Command node -ErrorAction SilentlyContinue
if (-not $node) {
    Write-Error 'node no está en PATH'
    exit 2
}

$puerto = Get-Random -Minimum 39000 -Maximum 39999
$cdp = Get-Random -Minimum 9300 -Maximum 9399
$temporales = Join-Path $env:TEMP ("oru-ui-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $temporales | Out-Null
$log = Join-Path $temporales 'server.log'
$servidor = $null
$codigo = 0

try {
    $servidor = Start-Process -FilePath (Resolve-Path -LiteralPath $Bin) -PassThru `
        -ArgumentList @('--addr', "127.0.0.1:$puerto", "--data=$temporales\datos") `
        -RedirectStandardOutput $log -RedirectStandardError (Join-Path $temporales 'server.err')

    $token = $null
    $limite = (Get-Date).AddSeconds($EsperaSegundos)
    while ((Get-Date) -lt $limite) {
        if ($servidor.HasExited) { break }
        if (Test-Path -LiteralPath $log) {
            $m = Select-String -Path $log -Pattern 'token=([0-9a-f]+)' | Select-Object -First 1
            if ($m) { $token = $m.Matches[0].Groups[1].Value; break }
        }
        Start-Sleep -Milliseconds 250
    }
    if (-not $token) {
        Write-Host 'FALLO: el servidor no publicó el token de arranque' -ForegroundColor Red
        if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log }
        $codigo = 1
    } else {
        $url = "http://127.0.0.1:$puerto/?token=$token"
        & node (Join-Path $PSScriptRoot 'smoke-ui-render.mjs') $url $Edge $cdp
        $codigo = $LASTEXITCODE
    }
}
finally {
    if ($servidor -and -not $servidor.HasExited) { Stop-Process -Id $servidor.Id -Force }
    Remove-Item -LiteralPath $temporales -Recurse -Force -ErrorAction SilentlyContinue
}
exit $codigo
