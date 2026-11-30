# Compila la release de Windows del shell en Rust, arma el instalador NSIS y
# deja el manifiesto firmado que consulta el updater.
#
#   pwsh -File scripts\release.ps1 -Version 0.8.7 -Notes "Qué cambia"
#
# Deja en build\release\:
#   Oruscribe Agente.exe            el programa (Windows)
#   Oruscribe-Agente-Setup-*.exe    el instalador de Windows (NSIS)
#   latest.json                     el manifiesto
#   latest.json.sig                 firma Ed25519 obligatoria
#   SHA256.txt                      las huellas, para comparar a mano
#
# La versión de $Version tiene que coincidir con [workspace.package].version:
# el updater compara contra la versión compilada y una discrepancia ofrece una
# actualización falsa. El binario de Cargo se copia como "Oruscribe Agente.exe"
# porque ese es el nombre que usan orus-install, NSIS y el registro.
#
# El binario de Linux lo compila el workflow manual `Release Linux`.
# -LinuxArchive es obligatorio: el manifiesto público siempre ofrece Windows y Linux.
# Windows se compila aquí porque hace falta NSIS.
#
# El instalador necesita makensis (NSIS 3.11 o superior) en el PATH, en
# MAKENSIS, o en la carpeta normal de instalación de NSIS. La firma usa la
# herramienta Rust `signmanifest` de `orus-install` (D203): no se duplica el
# firmante.

param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$BaseUrl = "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v$Version",
    [string]$Notes = '',
    [string]$LinuxArchive = '',
    [string]$VerificarAssets = '',
    [switch]$SoloVerificar,
    [switch]$PermitirSinAuthenticode,
    [string]$MotivoSinAuthenticode = ''
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$out = Join-Path $repo 'build\release'
$exe = Join-Path $out 'Oruscribe Agente.exe'

# Busca makensis sin depender de que esté en el PATH. MAKENSIS gana para
# pruebas y para una instalación portable.
function Find-Makensis {
    if ($env:MAKENSIS -and (Test-Path -LiteralPath $env:MAKENSIS -PathType Leaf)) {
        return $env:MAKENSIS
    }
    $cmd = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $bases = @($env:ProgramFiles, ${env:ProgramFiles(x86)}, (Join-Path $env:LOCALAPPDATA 'Programs'))
    foreach ($base in $bases) {
        if (-not $base) { continue }
        $p = Join-Path $base 'NSIS\makensis.exe'
        if (Test-Path -LiteralPath $p -PathType Leaf) { return $p }
    }
    return $null
}

function Test-BaseUrlPublica {
    param([string]$BaseUrl, [string]$Version)

    $esperada = "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v$Version"
    if ($BaseUrl -cne $esperada) {
        throw "BaseUrl no es la release pública esperada: $BaseUrl"
    }
}

# La versión que ve el updater sale de Cargo, no del parámetro. Si no
# coinciden, se corta antes de compilar.
function Get-WorkspaceVersion {
    $texto = Get-Content (Join-Path $repo 'Cargo.toml') -Raw
    $bloque = [regex]::Match($texto, '(?ms)^\[workspace\.package\].*?(?=^\[)')
    if (-not $bloque.Success) { throw 'Cargo.toml no tiene [workspace.package]' }
    $version = [regex]::Match($bloque.Value, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $version.Success) { throw 'Cargo.toml no declara la versión del workspace' }
    return $version.Groups[1].Value
}

function Test-VersionDelArbolLinux {
    param([string]$Archivo, [string]$Esperada)

    $nombre = Split-Path $Archivo -Leaf
    $nombreEsperado = "oruscribe-agente-$Esperada-linux-x86_64.tar.gz"
    if ($nombre -ne $nombreEsperado) {
        throw "El tar.gz se llama $nombre; el manifiesto $Esperada solo puede apuntar a $nombreEsperado"
    }
    if (-not (Get-Command tar -ErrorAction SilentlyContinue)) {
        throw 'No hay tar para leer VERSION.txt del tar.gz; no se publica el manifiesto'
    }
    # El paquete se arma con `-C carpeta .`, así que el miembro puede llamarse
    # `./VERSION.txt` (GNU tar en Linux) o `VERSION.txt` (bsdtar en Windows).
    $contenido = (@(& tar -xOf $Archivo './VERSION.txt' 2>$null) -join "`n").Trim()
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrEmpty($contenido)) {
        $contenido = (@(& tar -xOf $Archivo 'VERSION.txt' 2>$null) -join "`n").Trim()
    }
    if ($LASTEXITCODE -ne 0 -or $contenido -ne $Esperada) {
        throw "VERSION.txt del tar.gz dice '$contenido'; el manifiesto dice $Esperada; no se publica"
    }
}

function Test-HuellasPublicadas {
    param([string]$Directorio, [string]$Version)

    $archivoHuellas = Join-Path $Directorio 'SHA256.txt'
    if (-not (Test-Path -LiteralPath $archivoHuellas -PathType Leaf)) {
        throw "No hay SHA256.txt en $Directorio"
    }
    $esperadas = @{}
    foreach ($linea in (Get-Content -LiteralPath $archivoHuellas)) {
        if ($linea -match '^\s*(\S+)\s+([0-9a-f]{64})\s*$') {
            $esperadas[$Matches[1]] = $Matches[2]
        }
    }
    $assets = [ordered]@{
        windows   = 'Oruscribe.Agente.exe'
        installer = "Oruscribe-Agente-Setup-$Version.exe"
        linux     = "oruscribe-agente-$Version-linux-x86_64.tar.gz"
    }
    foreach ($etiqueta in $assets.Keys) {
        if (-not $esperadas.Contains($etiqueta)) {
            throw "SHA256.txt no declara la huella de $etiqueta"
        }
        $ruta = Join-Path $Directorio $assets[$etiqueta]
        if (-not (Test-Path -LiteralPath $ruta -PathType Leaf)) {
            throw "Falta el asset $ruta en $Directorio"
        }
        $real = (Get-FileHash -LiteralPath $ruta -Algorithm SHA256).Hash.ToLower()
        if ($real -ne $esperadas[$etiqueta]) {
            throw "${etiqueta}: SHA256.txt dice $($esperadas[$etiqueta]) pero el asset descargado tiene $real"
        }
        Write-Host "  ${etiqueta}: sha256 correcto"
    }
}

function Test-ManifiestoPublicado {
    param(
        [string]$Manifiesto,
        [string]$Directorio,
        [string]$Version,
        [string]$BaseUrl,
        [string]$ArchivoWindows = 'Oruscribe.Agente.exe',
        [string]$ArchivoLinux = ''
    )

    if (-not (Test-Path -LiteralPath $Manifiesto -PathType Leaf)) {
        throw "Falta el manifiesto $Manifiesto"
    }
    $datos = Get-Content -LiteralPath $Manifiesto -Raw | ConvertFrom-Json -ErrorAction Stop
    if ([string]$datos.version -cne $Version) {
        throw "latest.json declara la versión '$($datos.version)' y se esperaba $Version"
    }
    if ([string]::IsNullOrWhiteSpace([string]$datos.notes)) {
        throw 'latest.json no trae la nota de release; no se publica una versión sin contexto'
    }
    if (-not $ArchivoLinux) {
        $ArchivoLinux = "oruscribe-agente-$Version-linux-x86_64.tar.gz"
    }
    $nombreLinux = Split-Path $ArchivoLinux -Leaf
    $nombreLinuxEsperado = "oruscribe-agente-$Version-linux-x86_64.tar.gz"
    if ($nombreLinux -cne $nombreLinuxEsperado) {
        throw "El tar.gz se llama $nombreLinux y el manifiesto exige $nombreLinuxEsperado"
    }
    $rutaWindows = if ([System.IO.Path]::IsPathRooted($ArchivoWindows)) {
        $ArchivoWindows
    } else {
        Join-Path $Directorio $ArchivoWindows
    }
    $rutaLinux = if ([System.IO.Path]::IsPathRooted($ArchivoLinux)) {
        $ArchivoLinux
    } else {
        Join-Path $Directorio $ArchivoLinux
    }
    foreach ($ruta in @($rutaWindows, $rutaLinux)) {
        if (-not (Test-Path -LiteralPath $ruta -PathType Leaf)) {
            throw "Falta el asset $ruta que debe anunciar latest.json"
        }
    }
    $hashWindows = (Get-FileHash -LiteralPath $rutaWindows -Algorithm SHA256).Hash.ToLower()
    $hashLinux = (Get-FileHash -LiteralPath $rutaLinux -Algorithm SHA256).Hash.ToLower()
    $base = $BaseUrl.TrimEnd('/')
    $esperados = [ordered]@{
        windows      = "$base/Oruscribe.Agente.exe"
        sha256       = $hashWindows
        linux        = "$base/$nombreLinux"
        linux_sha256 = $hashLinux
    }
    foreach ($campo in $esperados.Keys) {
        $real = [string]$datos.$campo
        if ($real -cne $esperados[$campo]) {
            throw "latest.json: $campo dice '$real' y debería decir '$($esperados[$campo])'"
        }
    }
    Write-Host '  manifiesto: versión, URLs y huellas coinciden con los assets'
}

function Get-Signmanifest {
    & cargo build --quiet --workspace --locked --bin signmanifest
    if ($LASTEXITCODE -ne 0) { throw 'no se pudo compilar signmanifest; no se puede firmar ni verificar' }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
    $verificador = Join-Path $target 'debug\signmanifest.exe'
    if (-not (Test-Path -LiteralPath $verificador -PathType Leaf)) {
        throw "no encuentro el firmante compilado en $verificador"
    }
    return $verificador
}

function Test-FirmaManifiesto {
    param([string]$Manifiesto)

    $sig = "$Manifiesto.sig"
    if (-not (Test-Path -LiteralPath $sig -PathType Leaf)) {
        throw "Falta la firma $sig; no se publica ni se da por verificado un manifiesto sin firma"
    }
    $keysFile = Join-Path $repo 'crates\orus-install\src\update\keys.rs'
    $keysText = Get-Content -LiteralPath $keysFile -Raw
    $declaracion = [regex]::Match($keysText, 'TRUSTED_KEYS_B64\s*:\s*\[&str;\s*\d+\]\s*=\s*\[(.*?)\]', 'Singleline')
    if (-not $declaracion.Success) { throw 'no encuentro TRUSTED_KEYS_B64 en keys.rs; no se publica' }
    $llaves = @([regex]::Matches($declaracion.Groups[1].Value, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
    if ($llaves.Count -eq 0) { throw 'TRUSTED_KEYS_B64 no tiene llaves; no se publica' }
    $verificador = Get-Signmanifest
    $verificada = $false
    foreach ($publica in $llaves) {
        & $verificador -verify $Manifiesto -pub $publica 2>$null
        if ($LASTEXITCODE -eq 0) { $verificada = $true; break }
    }
    if (-not $verificada) {
        throw 'la firma no coincide con las llaves embebidas; el updater rechazaría el manifiesto'
    }
    Write-Host '  firma Ed25519: válida'
}

function Test-ExcepcionAuthenticode {
    param(
        [switch]$PermitirSinAuthenticode,
        [string]$MotivoSinAuthenticode = ''
    )

    if (-not $PermitirSinAuthenticode) {
        if (-not [string]::IsNullOrWhiteSpace($MotivoSinAuthenticode)) {
            throw '-MotivoSinAuthenticode requiere -PermitirSinAuthenticode'
        }
        return
    }
    if ([string]::IsNullOrWhiteSpace($MotivoSinAuthenticode)) {
        throw '-PermitirSinAuthenticode exige -MotivoSinAuthenticode; la excepción debe quedar documentada'
    }
    Write-Warning "EXCEPCIÓN AUTENTICODE: $MotivoSinAuthenticode"
}

function Test-AuthenticodePublicado {
    param(
        [string]$Directorio,
        [string]$Version,
        [string]$ArchivoWindows = 'Oruscribe.Agente.exe',
        [switch]$PermitirSinAuthenticode,
        [string]$MotivoSinAuthenticode = ''
    )

    foreach ($nombre in @($ArchivoWindows, "Oruscribe-Agente-Setup-$Version.exe")) {
        $ruta = Join-Path $Directorio $nombre
        if (-not (Test-Path -LiteralPath $ruta -PathType Leaf)) {
            throw "Falta el asset $ruta en $Directorio"
        }
        $firma = Get-AuthenticodeSignature -FilePath $ruta -ErrorAction Stop
        if ($PermitirSinAuthenticode -and $firma.Status -eq 'NotSigned') {
            Write-Warning "$nombre sin Authenticode por excepción: $MotivoSinAuthenticode"
            continue
        }
        if ($firma.Status -ne 'Valid') {
            throw "$nombre no tiene una firma Authenticode válida: $($firma.Status)"
        }
        Write-Host "  $nombre`: firma Authenticode válida"
    }
}

function Firmar-Authenticode {
    param([string]$Archivo, [string]$Huella)

    if (-not $Huella) {
        throw 'Falta ORUSCRIBE_AUTHENTICODE_THUMBPRINT; no se publica un ejecutable sin firma Authenticode válida'
    }
    $limpia = ($Huella -replace '[^0-9A-Fa-f]', '').ToUpperInvariant()
    $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$limpia" -ErrorAction Stop
    $firmado = Set-AuthenticodeSignature -FilePath $Archivo -Certificate $cert -ErrorAction Stop
    $comprobado = Get-AuthenticodeSignature -FilePath $Archivo -ErrorAction Stop
    if ($firmado.Status -ne 'Valid' -or $comprobado.Status -ne 'Valid') {
        throw "La firma Authenticode de $Archivo no es válida: $($comprobado.Status)"
    }
    Write-Host "Firmado Authenticode: $Archivo ($($comprobado.SignerCertificate.Subject))"
    return $true
}

Push-Location $repo
try {
    $workspaceVersion = Get-WorkspaceVersion
    if ($Version -ne $workspaceVersion) {
        throw "La versión pedida ($Version) no coincide con la del workspace ($workspaceVersion); el updater compara contra la compilada"
    }
    Test-BaseUrlPublica -BaseUrl $BaseUrl -Version $Version
    Test-ExcepcionAuthenticode -PermitirSinAuthenticode:$PermitirSinAuthenticode -MotivoSinAuthenticode $MotivoSinAuthenticode
    if ($SoloVerificar) {
        if (-not $VerificarAssets) {
            throw '-SoloVerificar necesita -VerificarAssets <carpeta con los assets descargados de la release>'
        }
        Test-HuellasPublicadas -Directorio $VerificarAssets -Version $Version
        Test-AuthenticodePublicado -Directorio $VerificarAssets -Version $Version -PermitirSinAuthenticode:$PermitirSinAuthenticode -MotivoSinAuthenticode $MotivoSinAuthenticode
        $manifiesto = Join-Path $VerificarAssets 'latest.json'
        if (-not (Test-Path -LiteralPath $manifiesto -PathType Leaf)) {
            throw "Falta $manifiesto; no se dan por verificados solo los binarios"
        }
        Test-FirmaManifiesto -Manifiesto $manifiesto
        Test-ManifiestoPublicado -Manifiesto $manifiesto -Directorio $VerificarAssets -Version $Version -BaseUrl $BaseUrl
        $archivoLinux = Join-Path $VerificarAssets "oruscribe-agente-$Version-linux-x86_64.tar.gz"
        Test-VersionDelArbolLinux -Archivo $archivoLinux -Esperada $Version
        Write-Host 'OK: firmas y SHA256.txt coinciden con los assets y el tar.gz anuncia la versión del manifiesto'
        return
    }

    if ([string]::IsNullOrWhiteSpace($Notes)) {
        throw 'Falta -Notes; una release pública necesita una nota con el cambio y sus riesgos'
    }
    if (-not $env:ORUSCRIBE_SIGNING_KEY -or -not (Test-Path -LiteralPath $env:ORUSCRIBE_SIGNING_KEY -PathType Leaf)) {
        throw 'Falta ORUSCRIBE_SIGNING_KEY o el archivo de llave; no se publica un manifiesto sin firma'
    }
    if (-not $PermitirSinAuthenticode -and -not $env:ORUSCRIBE_AUTHENTICODE_THUMBPRINT) {
        throw 'Falta ORUSCRIBE_AUTHENTICODE_THUMBPRINT; no se publican binarios sin firma Authenticode'
    }
    if (-not $env:ORUSCRIBE_SENTRY_DSN) {
        throw 'Falta ORUSCRIBE_SENTRY_DSN; un binario sin telemetría de errores no se publica'
    }
    if (-not $LinuxArchive) {
        throw 'Falta -LinuxArchive; una release pública tiene que ofrecer Windows y Linux'
    }

    Write-Host 'Verificador de publicación...'
    & pwsh -NoProfile -File (Join-Path $repo 'scripts\test-release.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'el verificador de publicación falló; no se publica' }

    Write-Host 'Formato...'
    & cargo fmt --all -- --check
    if ($LASTEXITCODE -ne 0) { throw 'el formato no está limpio; no se publica' }

    Write-Host 'Lint y frontend...'
    & python scripts/lint-tests.py
    if ($LASTEXITCODE -ne 0) { throw 'el lint de tests falló; no se publica' }
    $pruebasFrontend = @(Get-ChildItem -LiteralPath (Join-Path $repo 'frontend\tests') -Filter '*.test.mjs' -File | ForEach-Object { $_.FullName })
    if ($pruebasFrontend.Count -eq 0) { throw 'no hay pruebas del frontend; no se publica' }
    & node --test @pruebasFrontend
    if ($LASTEXITCODE -ne 0) { throw 'las pruebas del frontend fallaron; no se publica' }
    Get-ChildItem -LiteralPath (Join-Path $repo 'frontend\dist\js') -Recurse -File -Include '*.js','*.mjs' | ForEach-Object {
        Get-Content -LiteralPath $_.FullName -Raw | node --input-type=module --check
        if ($LASTEXITCODE -ne 0) { throw "sintaxis inválida en $($_.FullName); no se publica" }
    }

    Write-Host 'Clippy...'
    & cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings
    if ($LASTEXITCODE -ne 0) { throw 'clippy falló; no se publica' }

    Write-Host 'Suite completa...'
    & cargo test --workspace --locked --no-fail-fast -j 1
    if ($LASTEXITCODE -ne 0) { throw 'la suite completa falló; no se publica' }

    Write-Host 'Pruebas ignoradas de release...'
    & cargo build --workspace --locked --bin fake-provider -j 1
    if ($LASTEXITCODE -ne 0) { throw 'no se compiló el proveedor falso; no se publica' }
    & cargo test -p orus-app --locked --test integracion -j 1 -- --ignored agent_turno::
    if ($LASTEXITCODE -ne 0) { throw 'el turno completo falló; no se publica' }
    & cargo build --workspace --locked --bin orus-server --bin fake-provider -j 1
    if ($LASTEXITCODE -ne 0) { throw 'no se compiló el servidor de pruebas; no se publica' }
    & python scripts/e2e-real.py
    if ($LASTEXITCODE -ne 0) { throw 'la prueba real de la app falló; no se publica' }

    Write-Host "Compilando Windows $Version..."
    & cargo build --release --workspace --locked --bin orus-shell -j 1
    if ($LASTEXITCODE -ne 0) { throw "cargo build falló con $LASTEXITCODE" }

    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }
    $built = Join-Path $target 'release\orus-shell.exe'
    if (-not (Test-Path -LiteralPath $built -PathType Leaf)) {
        throw "no encuentro el binario compilado en $built"
    }
    Write-Host 'Humo de la release...'
    & pwsh -NoProfile -File (Join-Path $repo 'scripts\smoke-windows.ps1') -Bin $built
    if ($LASTEXITCODE -ne 0) { throw 'el humo de la release falló; no se publica' }

    New-Item -ItemType Directory -Force -Path $out | Out-Null
    Copy-Item -LiteralPath $built -Destination $exe -Force
    $pdb = Join-Path $target 'release\orus_shell.pdb'
    if (Test-Path -LiteralPath $pdb -PathType Leaf) {
        Copy-Item -LiteralPath $pdb -Destination (Join-Path $out "orus_shell-$Version.pdb") -Force
    }

    $makensis = Find-Makensis
    if (-not $makensis) {
        throw 'no encontré makensis.exe. Instala NSIS 3.11 o apunta MAKENSIS a makensis.exe; el instalador de Windows es obligatorio para publicar'
    }
    $installer = Join-Path $out "Oruscribe-Agente-Setup-$Version.exe"
    Write-Host 'Empaquetando el instalador de Windows (NSIS)...'
    & $makensis "/DVERSION=$Version" "/DAPP_FILE=$exe" "/DOUT_FILE=$installer" "/DICON_FILE=$(Join-Path $repo 'build\windows\icon.ico')" (Join-Path $repo 'build\windows\installer.nsi')
    if ($LASTEXITCODE -ne 0) { throw "makensis falló con $LASTEXITCODE" }
    if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) { throw 'makensis no dejó el instalador de Windows' }

    $huella = $env:ORUSCRIBE_AUTHENTICODE_THUMBPRINT
    if ($PermitirSinAuthenticode -and -not $huella) {
        Write-Warning "Windows $Version se empaqueta sin Authenticode por excepción: $MotivoSinAuthenticode"
        Test-AuthenticodePublicado -Directorio $out -Version $Version -ArchivoWindows 'Oruscribe Agente.exe' -PermitirSinAuthenticode -MotivoSinAuthenticode $MotivoSinAuthenticode
    } else {
        $null = Firmar-Authenticode -Archivo $exe -Huella $huella
        $null = Firmar-Authenticode -Archivo $installer -Huella $huella
    }

    $hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLower()
    $installerHash = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLower()

    # Linux es obligatorio: el updater de ahí consulta `linux` y
    # `linux_sha256` en vez de `windows` y `sha256`.
    if (-not (Test-Path -LiteralPath $LinuxArchive -PathType Leaf)) {
        throw "-LinuxArchive no existe: $LinuxArchive"
    }
    Test-VersionDelArbolLinux -Archivo $LinuxArchive -Esperada $Version
    $linuxHash = (Get-FileHash -LiteralPath $LinuxArchive -Algorithm SHA256).Hash.ToLower()
    $linuxUrl = "$BaseUrl/$(Split-Path $LinuxArchive -Leaf)"

    # El manifiesto conserva el nombre de asset que ya usa el updater.
    # `sha256` es la huella de Windows; `windows_sha256` no existe en el
    # Manifest de Rust y se ignora si queda en un latest.json viejo.
    $manifest = [ordered]@{
        version       = $Version
        notes         = $Notes
        windows       = "$BaseUrl/Oruscribe.Agente.exe"
        sha256        = $hash
        linux         = $linuxUrl
        linux_sha256  = $linuxHash
    }
    # LF fijo y sin BOM: la firma es sobre los bytes exactos, y git con autocrlf cambia CRLF.
    $json = ($manifest | ConvertTo-Json) -replace "`r`n", "`n"
    $latest = Join-Path $out 'latest.json'
    [System.IO.File]::WriteAllText($latest, $json + "`n", (New-Object System.Text.UTF8Encoding $false))

    Write-Host 'Firmando el manifiesto...'
    $firmante = Get-Signmanifest
    & $firmante -key $env:ORUSCRIBE_SIGNING_KEY -sign $latest
    if ($LASTEXITCODE -ne 0) { throw 'no se pudo firmar el manifiesto; no se publica' }
    Test-FirmaManifiesto -Manifiesto $latest
    $linuxResuelto = (Resolve-Path -LiteralPath $LinuxArchive).Path
    Test-ManifiestoPublicado -Manifiesto $latest -Directorio $out -Version $Version -BaseUrl $BaseUrl -ArchivoWindows $exe -ArchivoLinux $linuxResuelto

    $huellas = "windows   $hash`ninstaller $installerHash`nlinux     $linuxHash`n"
    $archivoHuellas = Join-Path $out 'SHA256.txt'
    Set-Content -LiteralPath $archivoHuellas -Value $huellas -Encoding ascii
    if ($VerificarAssets) {
        Test-HuellasPublicadas -Directorio $VerificarAssets -Version $Version
        Test-AuthenticodePublicado -Directorio $VerificarAssets -Version $Version -PermitirSinAuthenticode:$PermitirSinAuthenticode -MotivoSinAuthenticode $MotivoSinAuthenticode
        $manifiestoExterno = Join-Path $VerificarAssets 'latest.json'
        Test-FirmaManifiesto -Manifiesto $manifiestoExterno
        Test-ManifiestoPublicado -Manifiesto $manifiestoExterno -Directorio $VerificarAssets -Version $Version -BaseUrl $BaseUrl
        Test-VersionDelArbolLinux -Archivo (Join-Path $VerificarAssets "oruscribe-agente-$Version-linux-x86_64.tar.gz") -Esperada $Version
    }

    Write-Host ''
    Write-Host "Listo: $exe"
    Write-Host "  $([int]((Get-Item $exe).Length / 1MB)) MB  sha256 $hash"
    Write-Host "Listo: $installer"
    Write-Host "  $([int]((Get-Item $installer).Length / 1MB)) MB  sha256 $installerHash"
    Write-Host "Listo: $LinuxArchive"
    Write-Host "  sha256 $linuxHash"
    Write-Host "  manifiesto: $latest"
    $sig = Join-Path $out 'latest.json.sig'
    Write-Host "  firma:      $sig"
    Write-Host ''
    Write-Host "Sube el exe como Oruscribe.Agente.exe, el instalador, el tar.gz de Linux, latest.json y latest.json.sig, y el archivo generado $archivoHuellas como SHA256.txt a la release v$Version de JuanMS20/oruscribe-agente-descargas; no reescribas las huellas a mano. El manifiesto y su firma van juntos a la rama main de ese repositorio. Después verifica los assets descargados con: pwsh -File scripts\release.ps1 -Version $Version -SoloVerificar -VerificarAssets <carpeta con los assets>."
} finally {
    Pop-Location
}
