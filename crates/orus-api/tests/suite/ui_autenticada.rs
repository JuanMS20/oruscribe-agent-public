//! Servidor manual para ejercitar la UI autenticada sin credenciales reales.
//!
//! Usa `ConSesion` y `ConectorPrueba`: la app arranca con una sesión de prueba
//! y un backend de organización falso, sin tocar Supabase ni el perfil real.
//! Se ejecuta con:
//!
//!   cargo test -p orus-api --test integracion ui_autenticada:: -- --ignored --nocapture
//!
//! Imprime `URL=...` y sirve la UI real desde `frontend/dist`. Se detiene al
//! crear el archivo indicado en `ORUSCRIBE_UI_PARAR` o a los 5 minutos.

use std::sync::Arc;
use std::time::Duration;

use super::soporte::{AppDePrueba, ConSesion, ConectorPrueba, con_runtime};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use orus_api::router;
use tokio::net::TcpListener;

async fn estatico(uri: Uri) -> Response {
    let ruta = uri.path().trim_start_matches('/');
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("frontend/dist");
    let relativa = if ruta.is_empty() { "index.html" } else { ruta };
    let archivo = base.join(relativa);
    if !archivo.starts_with(&base) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(&archivo).await {
        Ok(bytes) => {
            let tipo = match archivo.extension().and_then(|ext| ext.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
                Some("svg") => "image/svg+xml",
                Some("png") => "image/png",
                Some("woff2") => "font/woff2",
                _ => "application/octet-stream",
            };
            ([(header::CONTENT_TYPE, tipo)], bytes).into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[test]
#[ignore]
fn servir_ui_autenticada() {
    con_runtime(async {
        let app = AppDePrueba::nuevo()
            .con_store(Box::new(ConSesion))
            .con_connector(Arc::new(ConectorPrueba))
            .con_clave(Some("sk-test-0000000000000000000000"))
            .construir();
        app.boot();
        for _ in 0..100 {
            let estado = serde_json::to_value(app.state()).expect("estado");
            if estado["status"] == "ready" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let direccion = listener.local_addr().expect("dirección");
        println!("URL=http://{direccion}/");
        let app = Arc::new(app);
        let rutas = router(app).fallback(estatico);
        tokio::spawn(async move {
            let _ = axum::serve(listener, rutas).await;
        });
        let parar = std::env::var_os("ORUSCRIBE_UI_PARAR").map(std::path::PathBuf::from);
        let limite = std::time::Instant::now() + Duration::from_secs(300);
        loop {
            if parar.as_ref().is_some_and(|ruta| ruta.exists())
                || std::time::Instant::now() >= limite
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}
