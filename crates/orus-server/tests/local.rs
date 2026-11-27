//! El agente con clave propia funciona sin sesión de Oruscribe.

mod soporte;

use serde_json::Value;
use serial_test::serial;
use soporte::levantar;

#[tokio::test]
#[serial]
async fn conversaciones_locales_responden_sin_sesion() {
    let datos = tempfile::tempdir().expect("carpeta temporal");
    let (addr, token, servidor) = levantar(datos.path()).await;
    let respuesta = reqwest::Client::new()
        .get(format!("http://{addr}/api/agent/conversations"))
        .header("cookie", format!("orus_token={token}"))
        .send()
        .await
        .expect("listar conversaciones locales");

    assert_eq!(respuesta.status(), 200, "sin sesión no debe ser 500");
    let cuerpo: Value = respuesta.json().await.expect("JSON de conversaciones");
    assert_eq!(cuerpo, serde_json::json!([]));

    servidor.abort();
    let _ = servidor.await;
}
