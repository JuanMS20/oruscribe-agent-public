$ErrorActionPreference = 'Stop'

$repo = Split-Path $PSScriptRoot -Parent
$release = Join-Path $repo 'scripts/release.ps1'
$errores = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($release, [ref]$null, [ref]$errores)
if ($errores.Count -gt 0) {
    throw ($errores | ForEach-Object { $_.Message }) -join "`n"
}
foreach ($nombre in @('Get-WorkspaceVersion', 'Get-Signmanifest', 'Test-BaseUrlPublica', 'Test-ManifiestoPublicado', 'Test-HuellasPublicadas', 'Test-VersionDelArbolLinux', 'Test-ExcepcionAuthenticode', 'Test-AuthenticodePublicado', 'Test-FirmaManifiesto')) {
    $funcion = $ast.Find({
        param($nodo)
        $nodo -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
            $nodo.Name -eq $nombre
    }, $true)
    if (-not $funcion) {
        throw "release.ps1 no expone $nombre"
    }
    Invoke-Expression $funcion.Extent.Text
}

$dir = Join-Path ([System.IO.Path]::GetTempPath()) ("orus-release-test-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir | Out-Null
try {
    $version = Get-WorkspaceVersion
    $casosCli = @(
        @{
            Nombre = 'BaseUrl ajena'
            Argumentos = @('-Version', $version, '-BaseUrl', "https://example.com/releases/download/v$version", '-SoloVerificar', '-VerificarAssets', $dir)
            Texto = 'BaseUrl no es la release pública esperada'
        },
        @{
            Nombre = 'verificación sin carpeta'
            Argumentos = @('-Version', $version, '-SoloVerificar')
            Texto = '-SoloVerificar necesita -VerificarAssets'
        },
        @{
            Nombre = 'atajo de pruebas retirado'
            Argumentos = @('-Version', $version, '-SkipTests')
            Texto = 'SkipTests'
        },
        @{
            Nombre = 'excepción Authenticode sin motivo'
            Argumentos = @('-Version', $version, '-PermitirSinAuthenticode', '-SoloVerificar', '-VerificarAssets', $dir)
            Texto = '-PermitirSinAuthenticode exige -MotivoSinAuthenticode'
        },
        @{
            Nombre = 'motivo sin autorizar excepción'
            Argumentos = @('-Version', $version, '-MotivoSinAuthenticode', 'prueba', '-SoloVerificar', '-VerificarAssets', $dir)
            Texto = '-MotivoSinAuthenticode requiere -PermitirSinAuthenticode'
        }
    )
    foreach ($caso in $casosCli) {
        $salida = @(& pwsh -NoProfile -File $release @($caso.Argumentos) 2>&1)
        $codigo = $LASTEXITCODE
        $textoSalida = $salida -join "`n"
        if ($codigo -eq 0 -or $textoSalida -notlike "*$($caso.Texto)*") {
            throw "$($caso.Nombre): el script no falló como debía (código $codigo): $textoSalida"
        }
        Write-Host "  CLI: $($caso.Nombre) rechazada"
    }

    $baseCorrecta = 'https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9'
    Test-BaseUrlPublica -BaseUrl $baseCorrecta -Version '9.9.9'
    Write-Host '  BaseUrl correcta: aceptada'
    foreach ($caso in @(
        @{ Texto = 'protocolo'; Valor = 'http://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9' },
        @{ Texto = 'host'; Valor = 'https://example.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9' },
        @{ Texto = 'versión'; Valor = 'https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.8' },
        @{ Texto = 'parámetros'; Valor = "$baseCorrecta?origen=otro" },
        @{ Texto = 'barra final'; Valor = "$baseCorrecta/" }
    )) {
        $rechazado = $false
        try {
            Test-BaseUrlPublica -BaseUrl $caso.Valor -Version '9.9.9'
        } catch {
            $rechazado = $true
        }
        if (-not $rechazado) {
            throw "BaseUrl incorrecta ($($caso.Texto)): el verificador la aceptó"
        }
        Write-Host "  BaseUrl con $($caso.Texto) incorrecto: rechazada"
    }

    $windows = Join-Path $dir 'Oruscribe.Agente.exe'
    $installer = Join-Path $dir 'Oruscribe-Agente-Setup-9.9.9.exe'
    $linux = Join-Path $dir 'oruscribe-agente-9.9.9-linux-x86_64.tar.gz'
    $paquete = Join-Path $dir 'paquete'
    New-Item -ItemType Directory -Path $paquete | Out-Null
    [System.IO.File]::WriteAllBytes($windows, [byte[]](1, 2, 3, 4))
    [System.IO.File]::WriteAllBytes($installer, [byte[]](5, 6, 7))
    Set-Content -LiteralPath (Join-Path $paquete 'VERSION.txt') -Value '9.9.9' -Encoding ascii
    & tar -czf $linux -C $paquete .
    if ($LASTEXITCODE -ne 0) { throw 'no se pudo crear el tar.gz de prueba' }
    $hashWindows = (Get-FileHash -LiteralPath $windows -Algorithm SHA256).Hash.ToLower()
    $hashInstaller = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLower()
    $hashLinux = (Get-FileHash -LiteralPath $linux -Algorithm SHA256).Hash.ToLower()
    $base = $baseCorrecta
    $manifiesto = Join-Path $dir 'latest.json'

    $correcto = @{
        version       = '9.9.9'
        notes         = 'nota de prueba'
        windows       = "$base/Oruscribe.Agente.exe"
        sha256        = $hashWindows
        linux         = "$base/oruscribe-agente-9.9.9-linux-x86_64.tar.gz"
        linux_sha256  = $hashLinux
    }
    $correcto | ConvertTo-Json | Set-Content -LiteralPath $manifiesto -Encoding utf8
    Test-ManifiestoPublicado -Manifiesto $manifiesto -Directorio $dir -Version '9.9.9' -BaseUrl $base
    Write-Host '  manifiesto correcto: aceptado'

    $casos = @(
        @{ Campo = 'version'; Valor = '9.9.8'; Texto = 'versión' },
        @{ Campo = 'notes'; Valor = ''; Texto = 'nota de release' },
        @{ Campo = 'windows'; Valor = "$base/otro.exe"; Texto = 'windows' },
        @{ Campo = 'sha256'; Valor = ('0' * 64); Texto = 'sha256' },
        @{ Campo = 'linux'; Valor = "$base/otro.tar.gz"; Texto = 'linux' },
        @{ Campo = 'linux_sha256'; Valor = ('0' * 64); Texto = 'linux_sha256' }
    )
    foreach ($caso in $casos) {
        $datos = $correcto.Clone()
        $datos[$caso.Campo] = $caso.Valor
        $datos | ConvertTo-Json | Set-Content -LiteralPath $manifiesto -Encoding utf8
        $rechazado = $false
        $mensaje = ''
        try {
            Test-ManifiestoPublicado -Manifiesto $manifiesto -Directorio $dir -Version '9.9.9' -BaseUrl $base
        } catch {
            $rechazado = $true
            $mensaje = $_.Exception.Message
        }
        if (-not $rechazado -or $mensaje -notlike "*$($caso.Texto)*") {
            throw "$($caso.Campo): el verificador no rechazó el manifiesto incorrecto con el error esperado: $mensaje"
        }
        Write-Host "  $($caso.Campo) incorrecto: rechazado"
    }
    $rechazado = $false
    $mensaje = ''
    try {
        Test-FirmaManifiesto -Manifiesto $manifiesto
    } catch {
        $rechazado = $true
        $mensaje = $_.Exception.Message
    }
    if (-not $rechazado -or $mensaje -notlike '*falta la firma*') {
        throw "manifiesto sin firma: el verificador no lo rechazó: $mensaje"
    }
    Write-Host '  manifiesto sin firma Ed25519: rechazado'

    $huellas = "windows   $hashWindows`ninstaller $hashInstaller`nlinux     $hashLinux`n"
    $archivoHuellas = Join-Path $dir 'SHA256.txt'
    Set-Content -LiteralPath $archivoHuellas -Value $huellas -Encoding ascii
    Test-HuellasPublicadas -Directorio $dir -Version '9.9.9'
    Write-Host '  SHA256.txt correcto: aceptado'

    [System.IO.File]::AppendAllBytes($windows, [byte[]](9))
    $rechazado = $false
    $mensaje = ''
    try {
        Test-HuellasPublicadas -Directorio $dir -Version '9.9.9'
    } catch {
        $rechazado = $true
        $mensaje = $_.Exception.Message
    }
    if (-not $rechazado -or $mensaje -notlike '*windows*') {
        throw "asset modificado: el verificador de huellas no lo rechazó: $mensaje"
    }
    [System.IO.File]::WriteAllBytes($windows, [byte[]](1, 2, 3, 4))
    Write-Host '  Windows con huella incorrecta: rechazado'

    Test-VersionDelArbolLinux -Archivo $linux -Esperada '9.9.9'
    Write-Host '  VERSION.txt correcto: aceptado'
    Set-Content -LiteralPath (Join-Path $paquete 'VERSION.txt') -Value '9.9.8' -Encoding ascii
    & tar -czf $linux -C $paquete .
    if ($LASTEXITCODE -ne 0) { throw 'no se pudo recrear el tar.gz de prueba' }
    $rechazado = $false
    $mensaje = ''
    try {
        Test-VersionDelArbolLinux -Archivo $linux -Esperada '9.9.9'
    } catch {
        $rechazado = $true
        $mensaje = $_.Exception.Message
    }
    if (-not $rechazado -or $mensaje -notlike '*VERSION.txt*') {
        throw "versión incorrecta en el tar.gz: el verificador no la rechazó: $mensaje"
    }
    Write-Host '  VERSION.txt incorrecto: rechazado'

    if ($IsWindows) {
        $rechazado = $false
        try {
            Test-AuthenticodePublicado -Directorio $dir -Version '9.9.9'
        } catch {
            $rechazado = $true
        }
        if (-not $rechazado) {
            throw 'binarios sin firma: el verificador Authenticode los aceptó'
        }
        Write-Host '  binarios sin Authenticode: rechazados'

        Test-ExcepcionAuthenticode -PermitirSinAuthenticode -MotivoSinAuthenticode 'prueba controlada de la excepción'
        if ($IsWindows) {
            $ensamblado = Join-Path $dir 'sin-firma.dll'
            Add-Type -TypeDefinition 'public class SinFirma {}' -OutputAssembly $ensamblado
            $dirExcepcion = Join-Path $dir 'excepcion-authenticode'
            New-Item -ItemType Directory -Path $dirExcepcion | Out-Null
            Copy-Item -LiteralPath $ensamblado -Destination (Join-Path $dirExcepcion 'Oruscribe.Agente.exe')
            Copy-Item -LiteralPath $ensamblado -Destination (Join-Path $dirExcepcion 'Oruscribe Agente.exe')
            Copy-Item -LiteralPath $ensamblado -Destination (Join-Path $dirExcepcion 'Oruscribe-Agente-Setup-9.9.9.exe')
            Test-AuthenticodePublicado -Directorio $dirExcepcion -Version '9.9.9' -PermitirSinAuthenticode -MotivoSinAuthenticode 'prueba controlada de la excepción'
            Test-AuthenticodePublicado -Directorio $dirExcepcion -Version '9.9.9' -ArchivoWindows 'Oruscribe Agente.exe' -PermitirSinAuthenticode -MotivoSinAuthenticode 'prueba controlada de la excepción'
            $rechazado = $false
            try {
                Test-AuthenticodePublicado -Directorio $dir -Version '9.9.9' -PermitirSinAuthenticode -MotivoSinAuthenticode 'no debe aceptar archivos inválidos'
            } catch {
                $rechazado = $true
            }
            if (-not $rechazado) {
                throw 'la excepción Authenticode aceptó un archivo que no es un PE sin firma'
            }
            Write-Host '  archivo inválido: rechazado incluso con excepción Authenticode'
        }
        Write-Host '  binarios sin Authenticode: aceptados solo con excepción explícita'
    }

    Write-Host 'OK: el verificador de publicación rechaza manifiestos y assets que no coinciden'
} finally {
    Remove-Item -LiteralPath $dir -Recurse -Force
}
