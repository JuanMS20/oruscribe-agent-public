//! Utilidades que comparten las pruebas: un servidor loopback, respuestas JSON
//! y SSE, las piezas del stream crudo para los bordes de red y el contrato HTTP
//! que hablan los tres proveedores.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use orus_core::Message;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::openai::MAX_CUERPO_ERR;
use crate::types::{ChatRequest, Provider};

/// Servidor loopback con un handler para cualquier ruta.
pub(crate) async fn servidor<H, Fut>(handler: H) -> String
where
    H: Fn(Request) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Response> + Send + 'static,
{
    let app = axum::Router::new().fallback(handler);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("el servidor de prueba debe escuchar");
    let addr = listener.local_addr().expect("dirección del servidor");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

pub(crate) fn con_json(status: u16, cuerpo: impl Into<String>) -> Response {
    (
        StatusCode::from_u16(status).expect("código HTTP válido"),
        [(header::CONTENT_TYPE, "application/json")],
        cuerpo.into(),
    )
        .into_response()
}

/// Respuesta de un stream SSE completo, como la manda el proveedor.
pub(crate) fn sse(cuerpo: impl Into<String>) -> Response {
    ([(header::CONTENT_TYPE, "text/event-stream")], cuerpo.into()).into_response()
}

/// Une líneas `data:` con la línea vacía que cierra cada evento.
pub(crate) fn eventos(lineas: &[&str]) -> String {
    lineas.iter().map(|linea| format!("{linea}\n\n")).collect()
}

/// Petición mínima del contrato: un turno de usuario, sin herramientas.
pub(crate) fn peticion() -> ChatRequest {
    ChatRequest {
        model: "m".to_owned(),
        messages: vec![Message {
            role: "user".to_owned(),
            content: "hola".to_owned(),
            ..Message::default()
        }],
        tools: Vec::new(),
        on_delta: None,
        max_output_tokens: 0,
    }
}

pub(crate) fn fragmentos() -> Arc<Mutex<Vec<String>>> {
    Arc::new(Mutex::new(Vec::new()))
}

/// La misma petición pedida por partes, guardando cada fragmento en `fragmentos`.
pub(crate) fn peticion_con_delta(fragmentos: Arc<Mutex<Vec<String>>>) -> ChatRequest {
    ChatRequest {
        on_delta: Some(Box::new(move |texto: &str| {
            fragmentos
                .lock()
                .expect("los fragmentos se comparten")
                .push(texto.to_owned());
        })),
        ..peticion()
    }
}

pub(crate) fn cabecera(headers: &HeaderMap, nombre: &str) -> String {
    headers
        .get(nombre)
        .and_then(|valor| valor.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

pub(crate) async fn cuerpo_json(peticion: Request) -> Value {
    let bytes = to_bytes(peticion.into_body(), usize::MAX)
        .await
        .expect("cuerpo del pedido");
    serde_json::from_slice(&bytes).expect("el pedido debe ser JSON válido")
}

pub(crate) async fn cuerpo_texto(peticion: Request) -> String {
    let bytes = to_bytes(peticion.into_body(), usize::MAX)
        .await
        .expect("cuerpo del pedido");
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Lee la petición HTTP hasta la línea vacía que cierra las cabeceras.
pub(crate) async fn leer_peticion(socket: &mut TcpStream) {
    let mut buffer = [0u8; 4096];
    let _ = socket.read(&mut buffer).await;
}

async fn escribir(socket: &mut TcpStream, texto: &str) {
    socket
        .write_all(texto.as_bytes())
        .await
        .expect("el servidor de prueba escribe");
}

/// Un trozo del cuerpo con `Transfer-Encoding: chunked`.
pub(crate) async fn escribir_chunk(socket: &mut TcpStream, datos: &[u8]) {
    escribir(socket, &format!("{:x}\r\n", datos.len())).await;
    socket.write_all(datos).await.expect("datos del trozo");
    escribir(socket, "\r\n").await;
    socket.flush().await.expect("enviar el trozo");
}

pub(crate) async fn cabecera_stream(socket: &mut TcpStream) {
    cabecera_chunked(socket, "text/event-stream").await;
}

pub(crate) async fn cabecera_chunked(socket: &mut TcpStream, tipo: &str) {
    escribir(
        socket,
        &format!("HTTP/1.1 200 OK\r\nContent-Type: {tipo}\r\nTransfer-Encoding: chunked\r\n\r\n"),
    )
    .await;
}

pub(crate) async fn cabecera_json(socket: &mut TcpStream, cuerpo: &str) {
    escribir(
        socket,
        &format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{cuerpo}",
            cuerpo.len()
        ),
    )
    .await;
}

/// Cierra un cuerpo chunked sin cortar el stream.
pub(crate) async fn cerrar_stream(socket: &mut TcpStream) {
    escribir(socket, "0\r\n\r\n").await;
    let _ = socket.shutdown().await;
}

/// Loopback que atiende cada conexión con `atender`.
pub(crate) async fn servidor_crudo<F, Fut>(atender: F) -> String
where
    F: Fn(TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("el servidor de prueba debe escuchar");
    let addr = listener.local_addr().expect("dirección del servidor");
    let atender = Arc::new(atender);
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let atender = Arc::clone(&atender);
            tokio::spawn(async move { atender(socket).await });
        }
    });
    format!("http://{addr}")
}

/// Un proveedor bajo el contrato HTTP que comparten los tres clientes.
pub(crate) struct Contrato {
    pub nombre: &'static str,
    pub crear: fn(&str) -> Arc<dyn Provider>,
    /// Respuesta válida del proveedor con contenido `hola`.
    pub respuesta_ok: &'static str,
    /// La clave que usa `crear` y que nunca debe verse en un error.
    pub clave: &'static str,
    /// Cómo tacha la clave el cuerpo del error.
    pub marca_clave: &'static str,
}

/// La dirección se valida antes de mandar la clave: https o loopback.
pub(crate) async fn rechaza_direccion_insegura(caso: &Contrato) {
    let llamadas = Arc::new(AtomicUsize::new(0));
    let ok = caso.respuesta_ok;
    let servidor_url = servidor({
        let llamadas = Arc::clone(&llamadas);
        move |_peticion: Request| {
            let llamadas = Arc::clone(&llamadas);
            async move {
                llamadas.fetch_add(1, Ordering::SeqCst);
                con_json(200, ok)
            }
        }
    })
    .await;
    let host = servidor_url
        .strip_prefix("http://")
        .expect("el servidor de prueba usa http");

    for (base, esperado) in [
        ("http://ejemplo.com".to_owned(), "https"),
        (format!("http://user:pass@{host}"), "usuario ni contraseña"),
        (String::new(), "no es válida"),
        ("ftp://x.com".to_owned(), "https"),
    ] {
        let error = (caso.crear)(&base)
            .chat(peticion())
            .await
            .expect_err("la dirección insegura debe rechazarse");
        assert!(
            error.to_string().contains(esperado),
            "{}: base {base:?}: {error}",
            caso.nombre
        );
    }
    assert_eq!(
        llamadas.load(Ordering::SeqCst),
        0,
        "{}: no debía contactar al proveedor",
        caso.nombre
    );
}

/// Reintenta 429 y 5xx; un 4xx que no es pasajero se devuelve al primer intento.
pub(crate) async fn clasifica_reintentos(caso: &Contrato) {
    let llamadas = Arc::new(AtomicUsize::new(0));
    let ok = caso.respuesta_ok;
    let servidor_url = servidor({
        let llamadas = Arc::clone(&llamadas);
        move |_peticion: Request| {
            let llamadas = Arc::clone(&llamadas);
            async move {
                match llamadas.fetch_add(1, Ordering::SeqCst) {
                    0 => con_json(429, r#"{"error":{"message":"espera"}}"#),
                    1 => con_json(502, r#"{"error":{"message":"caído"}}"#),
                    _ => con_json(200, ok),
                }
            }
        }
    })
    .await;
    let respuesta = (caso.crear)(&servidor_url)
        .chat(peticion())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "{}: el tercer intento debía responder: {error}",
                caso.nombre
            )
        });
    assert_eq!(respuesta.message.content, "hola", "{}", caso.nombre);
    assert_eq!(
        llamadas.load(Ordering::SeqCst),
        3,
        "{}: debía reintentar 429 y 502",
        caso.nombre
    );

    let llamadas = Arc::new(AtomicUsize::new(0));
    let servidor_url = servidor({
        let llamadas = Arc::clone(&llamadas);
        move |_peticion: Request| {
            let llamadas = Arc::clone(&llamadas);
            async move {
                llamadas.fetch_add(1, Ordering::SeqCst);
                con_json(401, "")
            }
        }
    })
    .await;
    let error = (caso.crear)(&servidor_url)
        .chat(peticion())
        .await
        .expect_err("un 401 no se reintenta");
    assert_eq!(error.status, 401, "{}", caso.nombre);
    assert_eq!(
        llamadas.load(Ordering::SeqCst),
        1,
        "{}: un 401 no se reintenta",
        caso.nombre
    );
}

/// La redirección no se sigue: la clave no puede acabar en otro host.
pub(crate) async fn no_sigue_redirecciones(caso: &Contrato) {
    let destino_llamadas = Arc::new(AtomicUsize::new(0));
    let ok = caso.respuesta_ok;
    let destino = servidor({
        let destino_llamadas = Arc::clone(&destino_llamadas);
        move |_peticion: Request| {
            let destino_llamadas = Arc::clone(&destino_llamadas);
            async move {
                destino_llamadas.fetch_add(1, Ordering::SeqCst);
                con_json(200, ok)
            }
        }
    })
    .await;
    let origen = servidor(move |_peticion: Request| {
        let destino = destino.clone();
        async move {
            let mut respuesta = con_json(307, "");
            *respuesta.status_mut() = StatusCode::TEMPORARY_REDIRECT;
            respuesta.headers_mut().insert(
                header::LOCATION,
                format!("{destino}/chat").parse().expect("Location válido"),
            );
            respuesta
        }
    })
    .await;

    let error = (caso.crear)(&origen)
        .chat(peticion())
        .await
        .expect_err("el proveedor redirigió y el cliente no debía seguir");
    assert_eq!(error.status, 307, "{}", caso.nombre);
    assert_eq!(
        destino_llamadas.load(Ordering::SeqCst),
        0,
        "{}: la petición con la clave llegó al destino de la redirección",
        caso.nombre
    );
}

/// El cuerpo del error tacha la clave y se recorta a [`MAX_CUERPO_ERR`].
pub(crate) async fn redacta_la_clave(caso: &Contrato) {
    let cuerpo = format!("la clave {} no sirve {}", caso.clave, "Z".repeat(1000));
    let servidor_url = servidor(move |_peticion: Request| {
        let cuerpo = cuerpo.clone();
        async move { con_json(401, &cuerpo) }
    })
    .await;

    let error = (caso.crear)(&servidor_url)
        .chat(peticion())
        .await
        .expect_err("un 401 debe fallar");
    let mensaje = error.to_string();
    assert!(
        !mensaje.contains(caso.clave),
        "{}: el error muestra la clave: {mensaje}",
        caso.nombre
    );
    assert!(
        mensaje.contains(caso.marca_clave),
        "{}: falta la clave cambiada por {}: {mensaje}",
        caso.nombre,
        caso.marca_clave
    );
    assert!(
        mensaje.contains("401"),
        "{}: falta el código 401: {mensaje}",
        caso.nombre
    );
    let zetas = mensaje.matches('Z').count();
    assert!(
        zetas > 0 && zetas <= MAX_CUERPO_ERR,
        "{}: el cuerpo tiene {zetas} caracteres, quería entre 1 y {MAX_CUERPO_ERR}",
        caso.nombre
    );
}
