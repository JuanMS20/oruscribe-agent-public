//! Cableado HTTP de `POST /api/agent/pick-folder` con la costura inyectada.

use std::path::PathBuf;
use std::sync::Arc;

use super::soporte::{AppDePrueba, levantar_api};
use orus_api::{Api, PickFolder};
use serde_json::Value;

struct Carpeta(PathBuf);

impl PickFolder for Carpeta {
    fn elegir(&self) -> Result<Option<String>, String> {
        Ok(Some(format!(
            "{}{}",
            self.0.display(),
            std::path::MAIN_SEPARATOR
        )))
    }
}

struct Cancelada;

impl PickFolder for Cancelada {
    fn elegir(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
}

async fn levantar(api: Api) -> (String, tokio::task::JoinHandle<std::io::Result<()>>) {
    levantar_api(api).await
}

fn app() -> Arc<orus_app::App> {
    Arc::new(AppDePrueba::nuevo().construir())
}

async fn pedir(base: &str, cuerpo: Option<Value>) -> reqwest::Response {
    let cliente = reqwest::Client::new();
    let peticion = cliente.post(format!("{base}/api/agent/pick-folder"));
    match cuerpo {
        Some(cuerpo) => peticion.json(&cuerpo).send().await,
        None => peticion.send().await,
    }
    .expect("POST pick-folder")
}

#[tokio::test]
async fn pick_folder_usa_la_costura_el_path_manual_y_el_selector() {
    let del_selector = PathBuf::from("carpeta").join("elegida");
    let api = Api::new(app()).with_pick_folder(Arc::new(Carpeta(del_selector.clone())));
    let (base, servidor) = levantar(api).await;

    let cuerpo: Value = pedir(&base, None).await.json().await.expect("JSON");
    assert_eq!(
        cuerpo["path"],
        del_selector.display().to_string(),
        "el selector devuelve la carpeta sin el separador final"
    );

    // Con selector cableado, la ruta manual del cuerpo tiene prioridad: es la
    // que la persona escribió y el diálogo no debe abrirse.
    let manual = tempfile::tempdir().expect("carpeta temporal");
    let cuerpo: Value = pedir(
        &base,
        Some(serde_json::json!({ "path": manual.path().display().to_string() })),
    )
    .await
    .json()
    .await
    .expect("JSON");
    assert_eq!(cuerpo["path"], manual.path().display().to_string());

    // `path` vacío cae al selector nativo.
    let cuerpo: Value = pedir(&base, Some(serde_json::json!({ "path": "" })))
        .await
        .json()
        .await
        .expect("JSON");
    assert_eq!(cuerpo["path"], del_selector.display().to_string());

    // Un JSON inválido responde 400 aunque haya selector cableado.
    let response = reqwest::Client::new()
        .post(format!("{base}/api/agent/pick-folder"))
        .header("content-type", "application/json")
        .body("esto no es json")
        .send()
        .await
        .expect("POST con cuerpo inválido");
    assert_eq!(response.status(), 400);

    servidor.abort();
    let _ = servidor.await;

    // Cancelar el diálogo no es un error ni devuelve path.
    let api = Api::new(app()).with_pick_folder(Arc::new(Cancelada));
    let (base, servidor) = levantar(api).await;
    let response = pedir(&base, None).await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.json::<Value>().await.expect("JSON"),
        serde_json::json!({}),
        "cancelar no devuelve path"
    );
    servidor.abort();
    let _ = servidor.await;
}

#[tokio::test]
async fn pick_folder_path_manual_valida_y_rechaza() {
    let base_dir = tempfile::tempdir().expect("carpeta temporal");
    let api = Api::new(app());
    let (base, servidor) = levantar(api).await;

    let con_separador = format!("{}{}", base_dir.path().display(), std::path::MAIN_SEPARATOR);
    let cuerpo: Value = pedir(&base, Some(serde_json::json!({ "path": con_separador })))
        .await
        .json()
        .await
        .expect("JSON");
    assert_eq!(cuerpo["path"], base_dir.path().display().to_string());

    let inexistente = base_dir.path().join("no-existe");
    let archivo = base_dir.path().join("archivo.txt");
    std::fs::write(&archivo, "no es una carpeta").expect("archivo de prueba");
    for (ruta, esperado) in [
        (
            "carpeta/relativa".to_owned(),
            "cada carpeta permitida tiene que ser una ruta absoluta".to_owned(),
        ),
        (
            inexistente.display().to_string(),
            format!(
                "la carpeta no existe o no es una carpeta: {}",
                inexistente.display()
            ),
        ),
        (
            archivo.display().to_string(),
            format!(
                "la carpeta no existe o no es una carpeta: {}",
                archivo.display()
            ),
        ),
    ] {
        let response = pedir(&base, Some(serde_json::json!({ "path": ruta }))).await;
        assert_eq!(response.status(), 400, "{ruta}");
        let cuerpo: Value = response.json().await.expect("JSON");
        assert_eq!(cuerpo["error"], esperado, "{ruta}");
    }

    // Las rutas UNC no son carpetas permitidas válidas.
    for ruta_unc in [r"\\servidor\recurso", "//servidor/recurso"] {
        let response = pedir(&base, Some(serde_json::json!({ "path": ruta_unc }))).await;
        assert_eq!(response.status(), 400, "UNC debe rechazarse: {ruta_unc}");
    }

    servidor.abort();
    let _ = servidor.await;
}

struct Bloqueante {
    entro: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    seguir: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl PickFolder for Bloqueante {
    fn elegir(&self) -> Result<Option<String>, String> {
        if let Some(tx) = self.entro.lock().expect("lock entro").take() {
            let _ = tx.send(());
        }
        if let Some(rx) = self.seguir.lock().expect("lock seguir").take() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(4));
        }
        Ok(None)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn pick_folder_no_bloquea_el_worker_async() {
    let (entro_tx, entro_rx) = std::sync::mpsc::channel();
    let (seguir_tx, seguir_rx) = std::sync::mpsc::channel();
    let api = Api::new(app()).with_pick_folder(Arc::new(Bloqueante {
        entro: std::sync::Mutex::new(Some(entro_tx)),
        seguir: std::sync::Mutex::new(Some(seguir_rx)),
    }));
    let (direccion, servidor) = levantar(api).await;

    let cliente = reqwest::Client::new();
    let dir_post = direccion.clone();
    let cli_post = cliente.clone();
    let post = tokio::spawn(async move {
        cli_post
            .post(format!("{dir_post}/api/agent/pick-folder"))
            .send()
            .await
            .expect("POST pick-folder")
    });

    tokio::task::spawn_blocking(move || {
        entro_rx
            .recv()
            .expect("PickFolder::elegir debe haberse llamado");
    })
    .await
    .expect("wait entro");

    let otro = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        cliente.get(format!("{direccion}/api/state")).send(),
    )
    .await
    .expect("el worker async no debe quedar bloqueado mientras PickFolder espera")
    .expect("GET /api/state");
    assert_eq!(otro.status(), 200);

    seguir_tx.send(()).expect("soltar selector");
    assert_eq!(post.await.expect("join post").status(), 200);

    servidor.abort();
    let _ = servidor.await;
}
