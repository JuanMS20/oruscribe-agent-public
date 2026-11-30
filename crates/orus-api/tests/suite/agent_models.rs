//! Cableado HTTP de `GET /api/agent/models`: consulta válida, caché y orden.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::soporte::{AppDePrueba, levantar_api};
use axum::Router;
use axum::routing::get;
use orus_api::Api;
use serde_json::Value;

async fn catalogo(cuerpo: &'static str) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let golpes = Arc::new(AtomicUsize::new(0));
    let contador = Arc::clone(&golpes);
    let app = Router::new().route(
        "/",
        get(move || {
            let contador = Arc::clone(&contador);
            async move {
                contador.fetch_add(1, Ordering::Relaxed);
                cuerpo
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener del catálogo");
    let direccion = listener.local_addr().expect("dirección local");
    let servidor = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("servidor del catálogo");
    });
    (format!("http://{direccion}"), golpes, servidor)
}

async fn modelos(catalogo_url: String, proveedor: &str) -> (Value, String) {
    let api = Api::new(Arc::new(AppDePrueba::nuevo().construir())).with_models_url(catalogo_url);
    let (base, servidor) = levantar_api(api).await;
    let respuesta = reqwest::get(format!("{base}/api/agent/models?provider={proveedor}"))
        .await
        .expect("GET models");
    let estado = respuesta.status();
    let texto = respuesta.text().await.expect("cuerpo");
    servidor.abort();
    let _ = servidor.await;
    assert_eq!(estado, 200, "cuerpo: {texto}");
    let cuerpo: Value = serde_json::from_str(&texto).expect("JSON");
    (cuerpo, texto)
}

#[tokio::test]
async fn agent_models_consulta_ordena_y_usa_la_cache() {
    let (catalogo_url, golpes, catalogo_servidor) = catalogo(
        r#"{
            "openai": {
                "z-ultimo": {"id":"z-ultimo","name":"Zeta"},
                "a-primero": {"id":"a-primero","name":"Alfa"}
            },
            "otro": {"ignorado": {"id":"ignorado","name":"Ignorado"}}
        }"#,
    )
    .await;

    // Un solo `Api` para comprobar la ventana de caché entre dos GET.
    let api = Api::new(Arc::new(AppDePrueba::nuevo().construir())).with_models_url(catalogo_url);
    let (base, servidor) = levantar_api(api).await;

    let cuerpo: Value = reqwest::get(format!("{base}/api/agent/models?provider=openai"))
        .await
        .expect("GET models")
        .json()
        .await
        .expect("JSON");
    let lista = cuerpo["models"].as_array().expect("lista de modelos");
    assert_eq!(lista.len(), 2, "solo van los modelos del proveedor");
    assert_eq!(lista[0]["id"], "a-primero");
    assert_eq!(lista[1]["id"], "z-ultimo");
    assert_eq!(golpes.load(Ordering::Relaxed), 1);

    let otra: Value = reqwest::get(format!("{base}/api/agent/models?provider=openai"))
        .await
        .expect("segundo GET models")
        .json()
        .await
        .expect("JSON");
    assert_eq!(otra["models"][0]["id"], "a-primero");
    assert_eq!(
        golpes.load(Ordering::Relaxed),
        1,
        "el catálogo se pide una sola vez por ventana de caché"
    );

    servidor.abort();
    let _ = servidor.await;
    catalogo_servidor.abort();
    let _ = catalogo_servidor.await;
}

#[tokio::test]
async fn agent_models_acepta_catalogo_con_campos_ausentes_o_nulos() {
    let (catalogo_url, _, catalogo_servidor) = catalogo(
        r#"{"openai":{"sin-nombre":{"id":"sin-nombre"},"nulos":{"id":null,"name":null}}}"#,
    )
    .await;
    let (cuerpo, _) = modelos(catalogo_url, "openai").await;
    let lista = cuerpo["models"].as_array().expect("lista de modelos");
    assert_eq!(lista.len(), 2, "{cuerpo}");
    assert_eq!(lista[0]["id"], "nulos");
    assert_eq!(lista[1]["id"], "sin-nombre");
    assert!(lista[0].get("name").is_none());
    assert!(lista[1].get("name").is_none());

    catalogo_servidor.abort();
    let _ = catalogo_servidor.await;
}
