//! Tests portados y
//! con un servidor HTTP local.
//! No tocan la red real ni el ejecutable de la suite.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

use super::paquete::{NOMBRE_BINARIO, extraer_binario};
use super::{
    ApplyLock, Error, Keys, Manifest, TRUSTED_KEYS_B64, check, check_with_keys, download,
    download_con, responde_version, swap,
};

use super::rollback;
use super::swap::intercambiar;

// ---------------------------------------------------------------------------
// Servidor local mínimo: una ruta por archivo, respuesta fija y cierre.
// ---------------------------------------------------------------------------

struct Ruta {
    estado: u16,
    cuerpo: Vec<u8>,
    cortada: bool,
}

impl Ruta {
    fn ok(cuerpo: Vec<u8>) -> Self {
        Self {
            estado: 200,
            cuerpo,
            cortada: false,
        }
    }

    fn estado(estado: u16) -> Self {
        Self {
            estado,
            cuerpo: Vec::new(),
            cortada: false,
        }
    }

    fn cortada(cuerpo: Vec<u8>) -> Self {
        Self {
            estado: 200,
            cuerpo,
            cortada: true,
        }
    }
}

struct Servidor {
    base: String,
    parar: Arc<AtomicBool>,
    hilo: Option<thread::JoinHandle<()>>,
}

impl Servidor {
    fn nuevo(rutas: Vec<(&str, Ruta)>) -> Self {
        let mapa: HashMap<String, Ruta> = rutas
            .into_iter()
            .map(|(ruta, respuesta)| (ruta.to_owned(), respuesta))
            .collect();
        Self::servir(mapa)
    }

    /// Rutas armadas con la URL base ya conocida: el manifiesto puede nombrar
    /// la descarga del propio loopback.
    fn con_base(rutas: impl FnOnce(&str) -> Vec<(&'static str, Vec<u8>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let direccion = listener.local_addr().unwrap();
        let mapa = rutas(&format!("http://{direccion}"))
            .into_iter()
            .map(|(ruta, cuerpo)| (ruta.to_owned(), Ruta::ok(cuerpo)))
            .collect();
        Self::con_listener(listener, mapa)
    }

    fn servir(mapa: HashMap<String, Ruta>) -> Self {
        Self::con_listener(TcpListener::bind("127.0.0.1:0").unwrap(), mapa)
    }

    fn con_listener(listener: TcpListener, mapa: HashMap<String, Ruta>) -> Self {
        listener.set_nonblocking(true).unwrap();
        let direccion = listener.local_addr().unwrap();
        let parar = Arc::new(AtomicBool::new(false));
        let parar_hilo = Arc::clone(&parar);
        let hilo = thread::spawn(move || {
            while !parar_hilo.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // El listener es no bloqueante para poder parar el hilo;
                        // el socket aceptado debe quedar bloqueante o la lectura
                        // de la petición puede adelantarse y cerrar sin respuesta.
                        let _ = stream.set_nonblocking(false);
                        atender(&mut stream, &mapa);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base: format!("http://{direccion}"),
            parar,
            hilo: Some(hilo),
        }
    }

    fn url(&self, ruta: &str) -> String {
        format!("{}{ruta}", self.base)
    }
}

impl Drop for Servidor {
    fn drop(&mut self) {
        self.parar.store(true, Ordering::Release);
        if let Some(hilo) = self.hilo.take() {
            let _ = hilo.join();
        }
    }
}

fn atender(stream: &mut TcpStream, rutas: &HashMap<String, Ruta>) {
    let mut lector = BufReader::new(&*stream);
    let mut primera = String::new();
    if lector.read_line(&mut primera).is_err() {
        return;
    }
    loop {
        let mut linea = String::new();
        match lector.read_line(&mut linea) {
            Ok(0) | Err(_) => break,
            Ok(_) if linea == "\r\n" || linea == "\n" => break,
            Ok(_) => {}
        }
    }
    drop(lector);

    let ruta = primera.split_whitespace().nth(1).unwrap_or("/");
    let Some(respuesta) = rutas.get(ruta) else {
        escribir(stream, 404, b"", false);
        return;
    };
    escribir(
        stream,
        respuesta.estado,
        &respuesta.cuerpo,
        respuesta.cortada,
    );
}

fn escribir(stream: &mut TcpStream, estado: u16, cuerpo: &[u8], cortada: bool) {
    let motivo = match estado {
        200 => "OK",
        302 => "Found",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    };
    let largo = if cortada {
        cuerpo.len() + 100
    } else {
        cuerpo.len()
    };
    let cabecera = format!(
        "HTTP/1.1 {estado} {motivo}\r\nContent-Length: {largo}\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(cabecera.as_bytes());
    let _ = stream.write_all(cuerpo);
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------
// Utilidades
// ---------------------------------------------------------------------------

fn sha256_hex(cuerpo: &[u8]) -> String {
    hex::encode(Sha256::digest(cuerpo))
}

fn cuerpo_manifiesto(descarga: &str, sha: &str) -> Vec<u8> {
    cuerpo_manifiesto_con_notas(descarga, sha, "")
}

fn cuerpo_manifiesto_con_notas(descarga: &str, sha: &str, notas: &str) -> Vec<u8> {
    serde_json::to_vec(&Manifest {
        version: "9.9.9".to_owned(),
        notes: notas.to_owned(),
        windows: descarga.to_owned(),
        sha256: sha.to_owned(),
        linux: descarga.to_owned(),
        linux_sha256: sha.to_owned(),
    })
    .unwrap()
}

fn servidor_manifiesto(cuerpo: Vec<u8>, firma: Option<Vec<u8>>) -> Servidor {
    let mut rutas = vec![("/latest.json", Ruta::ok(cuerpo))];
    if let Some(firma) = firma {
        rutas.push(("/latest.json.sig", Ruta::ok(firma)));
    }
    Servidor::nuevo(rutas)
}

fn publica(semilla: u8) -> String {
    STANDARD.encode(
        SigningKey::from_bytes(&[semilla; 32])
            .verifying_key()
            .to_bytes(),
    )
}

fn firma(semilla: u8, cuerpo: &[u8]) -> Vec<u8> {
    STANDARD
        .encode(
            SigningKey::from_bytes(&[semilla; 32])
                .sign(cuerpo)
                .to_bytes(),
        )
        .into_bytes()
}

fn mensaje(error: Error) -> String {
    error.to_string()
}

fn llaves(semillas: &[u8]) -> Keys {
    let publicas: Vec<String> = semillas.iter().map(|semilla| publica(*semilla)).collect();
    let textos: Vec<&str> = publicas.iter().map(String::as_str).collect();
    Keys::from_base64(&textos).unwrap()
}

// ---------------------------------------------------------------------------
// Chequeo del manifiesto
// ---------------------------------------------------------------------------

#[tokio::test]
async fn resultado_sin_url_omite_latest_notas_url_y_sha() {
    let info = check(&reqwest::Client::new(), "", "0.5.4").await.unwrap();
    assert!(!info.configured);
    assert!(!info.available);
    assert_eq!(info.current, "0.5.4");
    let valor = serde_json::to_value(&info).unwrap();
    assert_eq!(
        valor,
        serde_json::json!({
            "configured": false,
            "available": false,
            "current": "0.5.4",
        })
    );
}

#[tokio::test]
async fn resultado_disponible_lleva_las_siete_claves() {
    let descarga = Servidor::nuevo(vec![("/x.exe", Ruta::ok(b"exe nuevo".to_vec()))]);
    let cuerpo = b"exe nuevo";
    let manifiesto = servidor_manifiesto(
        cuerpo_manifiesto_con_notas(&descarga.url("/x.exe"), &sha256_hex(cuerpo), "notas nuevas"),
        None,
    );

    let info = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &Keys::empty(),
    )
    .await
    .unwrap();

    let valor = serde_json::to_value(&info).unwrap();
    assert_eq!(
        valor,
        serde_json::json!({
            "configured": true,
            "available": true,
            "current": "0.1.0",
            "latest": "9.9.9",
            "notes": "notas nuevas",
            "url": descarga.url("/x.exe"),
            "sha256": sha256_hex(cuerpo),
        })
    );
}

#[tokio::test]
async fn check_rechaza_manifiesto_con_huella_rota() {
    let letras = "z".repeat(64);
    for sha in ["", "abc", letras.as_str()] {
        let descarga = Servidor::nuevo(vec![("/x.exe", Ruta::ok(b"exe".to_vec()))]);
        let manifiesto = servidor_manifiesto(cuerpo_manifiesto(&descarga.url("/x.exe"), sha), None);
        let error = check_with_keys(
            &reqwest::Client::new(),
            &manifiesto.url("/latest.json"),
            "0.1.0",
            &Keys::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            mensaje(error),
            "el manifiesto no trae una huella válida para esta plataforma",
            "huella {sha:?}"
        );
    }
}

#[tokio::test]
async fn check_rechaza_descarga_de_otro_host() {
    let manifiesto = servidor_manifiesto(
        cuerpo_manifiesto("https://evil.example/x.exe", &"a".repeat(64)),
        None,
    );
    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &Keys::empty(),
    )
    .await
    .unwrap_err();
    let texto = mensaje(error);
    assert!(texto.contains("evil.example"), "{texto}");
    assert_eq!(
        texto,
        "la descarga no viene de un sitio permitido: evil.example"
    );
}

#[tokio::test]
async fn check_acepta_manifiesto_bueno() {
    let cuerpo = b"exe nuevo";
    let descarga = Servidor::nuevo(vec![("/x.exe", Ruta::ok(cuerpo.to_vec()))]);
    let manifiesto = servidor_manifiesto(
        cuerpo_manifiesto(&descarga.url("/x.exe"), &sha256_hex(cuerpo)),
        None,
    );

    let info = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &Keys::empty(),
    )
    .await
    .unwrap();

    assert!(info.available);
    assert_eq!(info.latest, "9.9.9");
    assert_eq!(info.url, descarga.url("/x.exe"));
}

#[tokio::test]
async fn check_version_nueva_sin_descarga_es_error() {
    let manifiesto = servidor_manifiesto(cuerpo_manifiesto("", ""), None);
    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &Keys::empty(),
    )
    .await
    .unwrap_err();
    let texto = mensaje(error);
    assert!(texto.contains("9.9.9"), "{texto}");
    assert_eq!(
        texto,
        "hay una versión nueva (9.9.9), pero todavía no está disponible para este sistema"
    );
}

#[tokio::test]
async fn check_misma_version_sin_descarga_esta_al_dia() {
    let manifiesto = servidor_manifiesto(cuerpo_manifiesto("", ""), None);
    let info = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "9.9.9",
        &Keys::empty(),
    )
    .await
    .unwrap();
    assert!(!info.available);
    assert_eq!(info.latest, "9.9.9");
    assert!(info.url.is_empty());
    assert!(info.sha256.is_empty());
}

#[tokio::test]
async fn check_rechaza_descarga_fuera_del_repositorio() {
    let casos = [
        (
            "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/Oruscribe.Agente.exe",
            true,
        ),
        (
            "https://github.com/otro/repo/releases/download/v9.9.9/Oruscribe.Agente.exe",
            false,
        ),
        (
            "https://github.com/JuanMS20/oruscribe-agente-descargas/../otro/Oruscribe.Agente.exe",
            false,
        ),
    ];
    for (descarga, valida) in casos {
        let manifiesto = servidor_manifiesto(cuerpo_manifiesto(descarga, &"a".repeat(64)), None);
        let resultado = check_with_keys(
            &reqwest::Client::new(),
            &manifiesto.url("/latest.json"),
            "0.1.0",
            &Keys::empty(),
        )
        .await;
        assert_eq!(resultado.is_ok(), valida, "{descarga}: {resultado:?}");
    }
}

#[tokio::test]
async fn check_servidor_413_da_el_codigo() {
    let manifiesto = Servidor::nuevo(vec![("/latest.json", Ruta::estado(413))]);
    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &Keys::empty(),
    )
    .await
    .unwrap_err();
    assert_eq!(mensaje(error), "el servidor de versiones respondió 413");
}

#[tokio::test]
async fn check_manifiesto_de_mas_de_un_mib_no_se_entiende() {
    let notas = "x".repeat(2 << 20);
    let manifiesto = servidor_manifiesto(
        cuerpo_manifiesto_con_notas(
            "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
            &"a".repeat(64),
            &notas,
        ),
        None,
    );
    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &Keys::empty(),
    )
    .await
    .unwrap_err();
    let texto = mensaje(error);
    assert!(
        texto.starts_with("el manifiesto no se entiende: "),
        "{texto}"
    );
}

// ---------------------------------------------------------------------------
// Firma Ed25519
// ---------------------------------------------------------------------------

#[test]
fn llaves_embebidas_estan_bien_formadas() {
    let keys = Keys::embedded().unwrap();
    assert_eq!(keys.len(), 2, "principal y respaldo");
    let decodificadas: Vec<Vec<u8>> = TRUSTED_KEYS_B64
        .iter()
        .map(|texto| STANDARD.decode(texto.as_bytes()).unwrap())
        .collect();
    for llave in &decodificadas {
        assert_eq!(llave.len(), 32);
    }
    assert_ne!(decodificadas[0], decodificadas[1]);
}

#[test]
fn llave_mal_formada_no_se_ignora() {
    for mala in ["no es base64!", "AAAA"] {
        let error = Keys::from_base64(&[mala]).unwrap_err();
        assert_eq!(
            mensaje(error),
            "una llave pública embebida está mal formada",
            "{mala}"
        );
    }
}

#[tokio::test]
async fn check_acepta_manifiesto_firmado() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let manifiesto = servidor_manifiesto(cuerpo.clone(), Some(firma(1, &cuerpo)));
    let keys = llaves(&[1]);

    let info = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &keys,
    )
    .await
    .unwrap();

    assert!(info.available);
    assert_eq!(info.latest, "9.9.9");
}

#[tokio::test]
async fn check_acepta_firma_de_la_llave_de_respaldo() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let manifiesto = servidor_manifiesto(cuerpo.clone(), Some(firma(2, &cuerpo)));
    let keys = llaves(&[1, 2]);

    let info = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &keys,
    )
    .await
    .unwrap();

    assert!(info.available);
}

#[tokio::test]
async fn check_rechaza_manifiesto_cambiado_despues_de_firmar() {
    let original = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let cambiado = cuerpo_manifiesto_con_notas(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
        "otra cosa",
    );
    let manifiesto = servidor_manifiesto(cambiado, Some(firma(1, &original)));
    let keys = llaves(&[1]);

    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &keys,
    )
    .await
    .unwrap_err();

    assert_eq!(
        mensaje(error),
        "el manifiesto no está firmado por Oruscribe; no se actualiza"
    );
}

#[tokio::test]
async fn check_rechaza_manifiesto_sin_firma() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let manifiesto = servidor_manifiesto(cuerpo, None);
    let keys = llaves(&[1]);

    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &keys,
    )
    .await
    .unwrap_err();

    assert_eq!(
        mensaje(error),
        "el manifiesto no está firmado por Oruscribe; no se actualiza"
    );
}

#[tokio::test]
async fn check_rechaza_firma_de_otra_llave() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let manifiesto = servidor_manifiesto(cuerpo.clone(), Some(firma(2, &cuerpo)));
    let keys = llaves(&[1]);

    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &keys,
    )
    .await
    .unwrap_err();

    assert_eq!(
        mensaje(error),
        "el manifiesto no está firmado por Oruscribe; no se actualiza"
    );
}

#[tokio::test]
async fn check_sin_llaves_no_exige_firma() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let manifiesto = servidor_manifiesto(cuerpo, None);

    let info = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &Keys::empty(),
    )
    .await
    .unwrap();

    assert!(info.available);
}

#[tokio::test]
async fn check_produccion_exige_firma() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let manifiesto = servidor_manifiesto(cuerpo, None);

    let error = check(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
    )
    .await
    .unwrap_err();

    assert_eq!(
        mensaje(error),
        "el manifiesto no está firmado por Oruscribe; no se actualiza"
    );
}

#[tokio::test]
async fn check_rechaza_firma_que_no_es_base64() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    let manifiesto = servidor_manifiesto(cuerpo, Some(b"no es base64!".to_vec()));
    let keys = llaves(&[1]);

    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &keys,
    )
    .await
    .unwrap_err();

    assert_eq!(
        mensaje(error),
        "el manifiesto no está firmado por Oruscribe; no se actualiza"
    );
}

#[tokio::test]
async fn check_rechaza_firma_de_mas_de_cuatro_kib() {
    let cuerpo = cuerpo_manifiesto(
        "https://github.com/JuanMS20/oruscribe-agente-descargas/releases/download/v9.9.9/x.exe",
        &"a".repeat(64),
    );
    // La firma válida va después de más de 4 KiB de espacios: el tope de
    // lectura corta antes de llegar a ella y el `trim` solo ve espacios.
    // Con la firma delante y relleno detrás, el rechazo venía de la
    // verificación y el test pasaba igual sin LIMITE_FIRMA (issue #98).
    let mut grande = vec![b' '; (4 << 10) + 1];
    grande.extend(firma(1, &cuerpo));
    let manifiesto = servidor_manifiesto(cuerpo, Some(grande));
    let keys = llaves(&[1]);

    let error = check_with_keys(
        &reqwest::Client::new(),
        &manifiesto.url("/latest.json"),
        "0.1.0",
        &keys,
    )
    .await
    .unwrap_err();

    assert_eq!(
        mensaje(error),
        "el manifiesto no está firmado por Oruscribe; no se actualiza"
    );
}

// ---------------------------------------------------------------------------
// Descarga
// ---------------------------------------------------------------------------

#[tokio::test]
async fn download_rechaza_sin_huella() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("nuevo.exe");
    let error = download(
        &reqwest::Client::new(),
        "http://127.0.0.1:9/x.exe",
        "",
        &dest,
    )
    .await
    .unwrap_err();
    assert_eq!(
        mensaje(error),
        "el manifiesto no trae una huella válida para esta plataforma"
    );
    assert!(!dest.exists());
}

#[tokio::test]
async fn download_rechaza_host_no_permitido() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("nuevo.exe");
    let error = download(
        &reqwest::Client::new(),
        "https://evil.example/x.exe",
        &"a".repeat(64),
        &dest,
    )
    .await
    .unwrap_err();
    assert_eq!(
        mensaje(error),
        "la descarga no viene de un sitio permitido: evil.example"
    );
    assert!(!dest.exists());
}

#[tokio::test]
async fn download_borra_el_archivo_con_huella_mala() {
    let servidor = Servidor::nuevo(vec![("/x.exe", Ruta::ok(b"exe".to_vec()))]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("nuevo.exe");

    let error = download(
        &reqwest::Client::new(),
        &servidor.url("/x.exe"),
        &"0".repeat(64),
        &dest,
    )
    .await
    .unwrap_err();

    assert_eq!(
        mensaje(error),
        "la descarga no coincide con la firma del manifiesto"
    );
    assert!(!dest.exists());
}

#[tokio::test]
async fn download_conserva_el_archivo_con_huella_buena() {
    let cuerpo = b"exe nuevo";
    let servidor = Servidor::nuevo(vec![("/x.exe", Ruta::ok(cuerpo.to_vec()))]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("nuevo.exe");

    download(
        &reqwest::Client::new(),
        &servidor.url("/x.exe"),
        &sha256_hex(cuerpo),
        &dest,
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read(&dest).unwrap().as_slice(), &cuerpo[..]);

    // El destino puede colgar de una carpeta que todavía no existe.
    let anidado = dir.path().join("sub").join("nuevo.exe");
    download(
        &reqwest::Client::new(),
        &servidor.url("/x.exe"),
        &sha256_hex(cuerpo),
        &anidado,
    )
    .await
    .unwrap();
    assert!(anidado.exists());
}

#[tokio::test]
async fn download_parcial_se_borra() {
    let cuerpo = b"exe nuevo";
    let servidor = Servidor::nuevo(vec![("/x.exe", Ruta::cortada(cuerpo.to_vec()))]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("nuevo.exe");

    let resultado = download(
        &reqwest::Client::new(),
        &servidor.url("/x.exe"),
        &sha256_hex(cuerpo),
        &dest,
    )
    .await;

    assert!(resultado.is_err(), "una descarga cortada no puede pasar");
    assert!(!dest.exists(), "no puede quedar un archivo a medias");
}

// ---------------------------------------------------------------------------
// Swap y candado
// ---------------------------------------------------------------------------

#[test]
fn swap_reemplaza_el_target() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("app");
    let descargado = dir.path().join("app.new");
    std::fs::write(&target, b"viejo").unwrap();
    std::fs::write(&descargado, b"nuevo").unwrap();

    swap(&descargado, &target).unwrap();

    assert_eq!(std::fs::read(&target).unwrap().as_slice(), &b"nuevo"[..]);
    assert!(!descargado.exists(), "el .new quedó en disco");
}

/// El swap deja `target.old` como copia de rescate en los dos sistemas:
/// el rollback depende de ese archivo. Sin esta aserción, una regresión que
/// deja de producir el .old queda verde (issue #98).
#[test]
fn swap_conserva_el_old_y_el_rollback_lo_restaura() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("app.exe");
    let descargado = dir.path().join("app.exe.new");
    std::fs::write(&target, b"viejo").unwrap();
    std::fs::write(&descargado, b"nuevo").unwrap();

    swap(&descargado, &target).unwrap();

    let old = dir.path().join("app.exe.old");
    assert_eq!(
        std::fs::read(&old).unwrap().as_slice(),
        &b"viejo"[..],
        "el swap no conservó la copia .old con el contenido viejo"
    );
    assert_eq!(std::fs::read(&target).unwrap().as_slice(), &b"nuevo"[..]);

    // La cadena completa de rescate: el .old que dejó el swap vuelve a su
    // sitio y la copia nueva queda como .failed para poder mirarla.
    rollback(&target).unwrap();
    assert_eq!(std::fs::read(&target).unwrap().as_slice(), &b"viejo"[..]);
    let failed = dir.path().join("app.exe.failed");
    assert_eq!(std::fs::read(&failed).unwrap().as_slice(), &b"nuevo"[..]);
}

#[test]
fn swap_con_restauracion_fallida_explica_donde_queda_la_copia() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("app.exe");
    let descargado = dir.path().join("app.exe.new");
    let old = dir.path().join("app.exe.old");
    std::fs::write(&target, b"viejo").unwrap();
    std::fs::write(&descargado, b"nuevo").unwrap();

    let error = intercambiar(&descargado, &target, |origen, destino| {
        if origen == descargado || (origen == old && destino == target) {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "bloqueado",
            ))
        } else {
            std::fs::rename(origen, destino)
        }
    })
    .expect_err("si fallan los dos renombres tiene que fallar el swap");

    assert!(error.to_string().contains("bloqueado"), "{error}");
    assert!(error.to_string().contains("restaurar"), "{error}");
    assert!(error.to_string().contains("app.exe.old"), "{error}");
    assert!(!target.exists(), "la app se quedó sin ejecutable");
    assert!(old.exists(), "la copia de rescate no se conservó");
}

#[test]
fn swap_conserva_el_target_si_falta_el_descargado() {
    let dir = tempfile::tempdir().unwrap();
    let target: PathBuf = dir.path().join("app");
    std::fs::write(&target, b"viejo").unwrap();

    let resultado = swap(&dir.path().join("no-existe"), &target);

    assert!(resultado.is_err(), "swap sin descarga no puede pasar");
    assert_eq!(std::fs::read(&target).unwrap().as_slice(), &b"viejo"[..]);
}

#[test]
fn candado_una_actualizacion_a_la_vez() {
    let candado = ApplyLock::new();
    let guardia = candado.try_acquire().unwrap();
    assert!(candado.try_acquire().is_none());
    drop(guardia);
    assert!(candado.try_acquire().is_some());
}

// ---------------------------------------------------------------------------
// Extracción del paquete
// ---------------------------------------------------------------------------

/// Arma un `.tar.gz` con las entradas dadas, todas modo 0755.
fn paquete_tar_gz(entradas: &[(&str, &[u8])]) -> Vec<u8> {
    let comprimido = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut constructor = tar::Builder::new(comprimido);
    for (nombre, cuerpo) in entradas {
        let mut cabecera = tar::Header::new_gnu();
        cabecera.set_mode(0o755);
        cabecera.set_size(cuerpo.len() as u64);
        cabecera.set_cksum();
        constructor
            .append_data(&mut cabecera, nombre, *cuerpo)
            .expect("entrada del tar");
    }
    constructor
        .into_inner()
        .expect("cerrar el tar")
        .finish()
        .expect("cerrar el gzip")
}

/// Como [`paquete_tar_gz`], con un nombre crudo en la cabecera: el constructor
/// de `tar` rechaza rutas absolutas y con `..`, y acá hace falta una que apunte
/// fuera del destino.
fn paquete_con_ruta_cruda(nombre: &[u8], cuerpo: &[u8]) -> Vec<u8> {
    let comprimido = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut constructor = tar::Builder::new(comprimido);
    let mut cabecera = tar::Header::new_gnu();
    cabecera.set_mode(0o755);
    cabecera.set_size(cuerpo.len() as u64);
    {
        let gnu = cabecera.as_gnu_mut().expect("cabecera gnu");
        gnu.name[..nombre.len()].copy_from_slice(nombre);
    }
    cabecera.set_cksum();
    constructor
        .append(&cabecera, cuerpo)
        .expect("entrada cruda del tar");
    constructor
        .into_inner()
        .expect("cerrar el tar")
        .finish()
        .expect("cerrar el gzip")
}

fn paquete_en(dir: &Path, contenido: &[u8]) -> PathBuf {
    let ruta = dir.join("paquete.tar.gz");
    std::fs::write(&ruta, contenido).expect("paquete");
    ruta
}

#[test]
fn extraer_deja_los_bytes_y_el_modo_del_binario() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let paquete = paquete_en(
        dir.path(),
        &paquete_tar_gz(&[
            ("install.sh", b"#!/bin/sh\necho hola\n"),
            (NOMBRE_BINARIO, b"soy el binario nuevo"),
        ]),
    );
    let destino = dir.path().join("nuevo");

    extraer_binario(&paquete, &destino).expect("extraer");

    assert_eq!(
        std::fs::read(&destino).expect("binario extraído"),
        b"soy el binario nuevo",
        "el contenido no es el de la entrada del binario"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let modo = std::fs::metadata(&destino)
            .expect("metadatos")
            .permissions()
            .mode();
        assert_eq!(
            modo & 0o777,
            0o755,
            "el binario tiene que quedar ejecutable"
        );
    }
}

#[test]
fn extraer_sin_el_binario_es_un_error_que_lo_nombra() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let paquete = paquete_en(
        dir.path(),
        &paquete_tar_gz(&[("install.sh", b"#!/bin/sh\necho hola\n")]),
    );
    let destino = dir.path().join("nuevo");

    let error = extraer_binario(&paquete, &destino).expect_err("falta el binario");

    assert!(
        error.to_string().contains(NOMBRE_BINARIO),
        "el error no nombra el binario que falta: {error}"
    );
    assert!(!destino.exists(), "no puede quedar un destino vacío");
}

#[test]
fn extraer_un_gzip_roto_es_un_error_claro() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let paquete = paquete_en(dir.path(), b"esto no es un gzip");
    let destino = dir.path().join("nuevo");

    let error = extraer_binario(&paquete, &destino).expect_err("gzip roto");

    assert!(
        error
            .to_string()
            .contains("paquete de actualización está roto"),
        "el error no explica que el paquete está roto: {error}"
    );
    assert!(!destino.exists(), "no puede quedar un destino a medias");
}

#[test]
fn extraer_no_usa_las_rutas_del_tar() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let paquete = paquete_en(
        dir.path(),
        &paquete_con_ruta_cruda(b"/etc/oruscribe-agente", b"binario"),
    );
    let destino = dir.path().join("nuevo");

    extraer_binario(&paquete, &destino).expect("extraer");

    assert_eq!(std::fs::read(&destino).expect("binario"), b"binario");
    assert!(
        !dir.path().join("etc").exists(),
        "el tar creó una carpeta a partir de su propia ruta"
    );
}

/// El binario que no contesta `--version` no llega al swap: en Linux se
/// comprueba sobre el `.new` extraído, antes de pisar el que corre, y el
/// original queda intacto.
#[test]
fn un_binario_que_no_responde_version_no_pisa_el_original() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let paquete = paquete_en(
        dir.path(),
        &paquete_tar_gz(&[(NOMBRE_BINARIO, b"esto no es un ejecutable")]),
    );
    let target = dir.path().join("app");
    std::fs::write(&target, b"original").expect("binario original");
    let nuevo = dir.path().join("app.new");

    extraer_binario(&paquete, &nuevo).expect("extraer");
    assert!(
        !responde_version(&nuevo),
        "un archivo de texto no puede contestar --version"
    );
    if responde_version(&nuevo) {
        swap(&nuevo, &target).expect("swap");
    }

    assert_eq!(
        std::fs::read(&target).expect("original"),
        b"original",
        "se pisó el original con un binario que no arranca"
    );
}

/// La otra cara: un binario que sí contesta `--version` pasa la comprobación.
#[cfg(unix)]
#[test]
fn un_binario_que_responde_version_pasa_la_comprobacion() {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let paquete = paquete_en(
        dir.path(),
        &paquete_tar_gz(&[(NOMBRE_BINARIO, b"#!/bin/sh\necho 9.9.9\nexit 0\n")]),
    );
    let nuevo = dir.path().join("app.new");

    extraer_binario(&paquete, &nuevo).expect("extraer");

    assert!(
        responde_version(&nuevo),
        "el binario extraído tiene que contestar --version"
    );
}

/// El flujo que hace `apply_update`: `check` con llaves desechables, descarga
/// con aviso de bytes, extracción del paquete (Linux), verificación del
/// binario extraído antes de pisar nada y swap.
#[tokio::test]
async fn el_flujo_completo_deja_el_binario_nuevo() {
    // Un script que contesta `--version` en Linux; en el resto de sistemas no
    // hay forma de fabricar un ejecutable que corra, así que el artefacto es un
    // archivo opaco y la verificación se salta.
    #[cfg(unix)]
    let binario: Vec<u8> =
        b"#!/bin/sh\n[ \"$1\" = \"--version\" ] && { echo 9.9.9; exit 0; }\nexit 1\n".to_vec();
    #[cfg(not(unix))]
    let binario: Vec<u8> = b"exe nuevo".to_vec();

    #[cfg(unix)]
    let descarga = paquete_tar_gz(&[(NOMBRE_BINARIO, &binario)]);
    #[cfg(not(unix))]
    let descarga = binario.clone();

    #[cfg(unix)]
    let ruta = "/paquete.tar.gz";
    #[cfg(not(unix))]
    let ruta = "/x.exe";

    let servidor = Servidor::con_base(|base| {
        let cuerpo_manifiesto = cuerpo_manifiesto(&format!("{base}{ruta}"), &sha256_hex(&descarga));
        vec![
            ("/latest.json", cuerpo_manifiesto.clone()),
            ("/latest.json.sig", firma(7, &cuerpo_manifiesto)),
            (ruta, descarga.clone()),
        ]
    });
    let http = reqwest::Client::new();
    let info = check_with_keys(&http, &servidor.url("/latest.json"), "0.1.0", &llaves(&[7]))
        .await
        .expect("check");
    assert!(info.available, "el manifiesto tiene que anunciar la nueva");

    let dir = tempfile::tempdir().expect("carpeta temporal");
    let paquete = dir.path().join("app.new.pkg");
    let mut avisos: Vec<(u64, Option<u64>)> = Vec::new();
    download_con(
        &http,
        &info.url,
        &info.sha256,
        &paquete,
        &mut |recibidos, total| avisos.push((recibidos, total)),
    )
    .await
    .expect("descarga");
    assert_eq!(
        avisos.last().copied(),
        Some((descarga.len() as u64, Some(descarga.len() as u64))),
        "la descarga tiene que avisar del tamaño completo"
    );

    let target = dir
        .path()
        .join(if cfg!(windows) { "app.exe" } else { "app" });
    std::fs::write(&target, b"viejo").expect("binario viejo");

    #[cfg(unix)]
    {
        let nuevo = dir.path().join("app.new");
        extraer_binario(&paquete, &nuevo).expect("extraer");
        let estado = std::process::Command::new(&nuevo)
            .arg("--version")
            .status()
            .expect("ejecutar el binario nuevo");
        assert!(
            estado.success(),
            "el binario extraído no responde --version"
        );
        swap(&nuevo, &target).expect("swap");
    }
    #[cfg(not(unix))]
    {
        swap(&paquete, &target).expect("swap");
    }

    assert_eq!(
        std::fs::read(&target).expect("destino"),
        binario,
        "el destino no quedó con los bytes nuevos"
    );
}
