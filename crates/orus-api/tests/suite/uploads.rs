//! Subidas multipart de tareas y chat.
//!
//! El backend de prueba anota lo que recibe; no hay red real, llavero ni
//! variables de entorno. Los casos de tamaño envían los bytes por loopback.

use std::sync::Arc;

use super::soporte::{
    AppDePrueba, BackendDePrueba, ConSesion, ConectorCompartido, afirmar_error, afirmar_ok,
    app_con, levantar,
};
use orus_app::{App, Backend};

const TOPE_ARCHIVO: usize = 25 * 1024 * 1024;

fn app_con_cuota() -> (Arc<BackendDePrueba>, App) {
    let backend = Arc::new(BackendDePrueba::sin_espacio());
    let conector: Arc<dyn Backend> = backend.clone();
    let app = AppDePrueba::nuevo()
        .con_store(Box::new(ConSesion))
        .con_connector(Arc::new(ConectorCompartido(conector)))
        .construir();
    (backend, app)
}

async fn enviar(base: &str, ruta: &str, formulario: reqwest::multipart::Form) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}{ruta}"))
        .multipart(formulario)
        .send()
        .await
        .expect("petición")
}

fn archivo(datos: &[u8], nombre: &str, mime: &str) -> reqwest::multipart::Part {
    reqwest::multipart::Part::bytes(datos.to_vec())
        .file_name(nombre.to_owned())
        .mime_str(mime)
        .expect("mime de prueba")
}

#[tokio::test]
async fn tareas_y_chat_envian_el_archivo_con_su_nombre_y_tipo() {
    let backend = Arc::new(BackendDePrueba::default());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    // El archivo va primero: el orden de los campos no puede importar.
    let cuerpo = afirmar_ok(
        enviar(
            &base,
            "/api/tasks/files",
            reqwest::multipart::Form::new()
                .part("file", archivo(b"hola", "carpeta/prueba.txt", "text/plain"))
                .text("task", "t1")
                .text("note", "avance inmune"),
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["update_id"], "u-1");
    {
        let visto = backend.subida_avance.lock().expect("avance");
        let (task, nombre, mime, datos, nota) = visto.as_ref().expect("avance");
        assert_eq!(task, "t1");
        assert_eq!(nombre, "prueba.txt");
        assert_eq!(mime, "text/plain");
        assert_eq!(datos, b"hola");
        assert_eq!(nota, "avance inmune");
    }

    // Una ruta absoluta de Windows se queda con el nombre base.
    let _ = afirmar_ok(
        enviar(
            &base,
            "/api/tasks/files",
            reqwest::multipart::Form::new()
                .part(
                    "file",
                    archivo(b"hola", r"C:\Users\ana\docs\informe.txt", "text/plain"),
                )
                .text("task", "t2"),
        )
        .await,
    )
    .await;
    {
        let visto = backend.subida_avance.lock().expect("avance");
        assert_eq!(visto.as_ref().expect("avance").0, "t2");
        assert_eq!(visto.as_ref().expect("avance").1, "informe.txt");
    }

    // Sin `Content-Type` en la parte, el contrato manda `application/octet-stream`.
    let cuerpo = afirmar_ok(
        enviar(
            &base,
            "/api/chat/files",
            reqwest::multipart::Form::new()
                .part(
                    "file",
                    reqwest::multipart::Part::bytes(b"binario".to_vec()).file_name("b.bin"),
                )
                .text("room", "r1")
                .text("body", "adjunto inmune"),
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["ok"], true);
    {
        let visto = backend.subida_chat.lock().expect("chat");
        let (sala, nombre, mime, datos, body) = visto.as_ref().expect("chat");
        assert_eq!(sala, "r1");
        assert_eq!(nombre, "b.bin");
        assert_eq!(mime, "application/octet-stream");
        assert_eq!(datos, b"binario");
        assert_eq!(body, "adjunto inmune");
    }
}

#[tokio::test]
async fn subidas_validan_archivo_y_sala_antes_del_backend() {
    let backend = Arc::new(BackendDePrueba::default());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    let formulario = reqwest::multipart::Form::new().text("task", "t1");
    let cuerpo = afirmar_error(enviar(&base, "/api/tasks/files", formulario).await, 400).await;
    assert_eq!(cuerpo["error"], "falta el archivo");

    let formulario = reqwest::multipart::Form::new().text("room", "r1");
    let cuerpo = afirmar_error(enviar(&base, "/api/chat/files", formulario).await, 400).await;
    assert_eq!(cuerpo["error"], "falta el archivo");

    // Sin archivo y sin sala gana el archivo, como `subida`.
    let formulario = reqwest::multipart::Form::new().text("body", "solo texto");
    let cuerpo = afirmar_error(enviar(&base, "/api/chat/files", formulario).await, 400).await;
    assert_eq!(cuerpo["error"], "falta el archivo");
    let formulario =
        reqwest::multipart::Form::new().part("file", archivo(b"hola", "a.txt", "text/plain"));
    let cuerpo = afirmar_error(enviar(&base, "/api/chat/files", formulario).await, 400).await;
    assert_eq!(cuerpo["error"], "falta la sala");

    assert!(backend.subida_avance.lock().expect("avance").is_none());
    assert!(backend.subida_chat.lock().expect("chat").is_none());
}

#[tokio::test]
async fn tope_de_25_mb_y_multipart_roto() {
    let backend = Arc::new(BackendDePrueba::default());
    let (base, _server) = levantar(app_con(Arc::clone(&backend))).await;

    // 3 MB superan el `DefaultBodyLimit` de 2 MB de axum: la ruta lo desactiva.
    let datos = vec![b'x'; 3 * 1024 * 1024];
    let cuerpo = afirmar_ok(
        enviar(
            &base,
            "/api/tasks/files",
            reqwest::multipart::Form::new()
                .part(
                    "file",
                    archivo(&datos, "tres.bin", "application/octet-stream"),
                )
                .text("task", "t1"),
        )
        .await,
    )
    .await;
    assert_eq!(cuerpo["update_id"], "u-1");
    assert_eq!(
        backend
            .subida_avance
            .lock()
            .expect("avance")
            .as_ref()
            .expect("avance")
            .3
            .len(),
        datos.len()
    );

    // 25 MB + 1 supera el tope del archivo pero no el de la petición: 400.
    let grande = vec![b'x'; TOPE_ARCHIVO + 1];
    let cuerpo = afirmar_error(
        enviar(
            &base,
            "/api/tasks/files",
            reqwest::multipart::Form::new()
                .part(
                    "file",
                    archivo(&grande, "grande.bin", "application/octet-stream"),
                )
                .text("task", "t1"),
        )
        .await,
        400,
    )
    .await;
    assert_eq!(cuerpo["error"], "el archivo supera los 25 MB");
    assert_eq!(cuerpo["code"], "archivo_grande");

    // Cabecera de parte sin la línea de cierre: multer no puede terminarla.
    let response = reqwest::Client::new()
        .post(format!("{base}/api/tasks/files"))
        .header("content-type", "multipart/form-data; boundary=limite")
        .body(
            "--limite\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\r\nhola",
        )
        .send()
        .await
        .expect("petición");
    let cuerpo = afirmar_error(response, 400).await;
    assert_eq!(cuerpo["error"], "el archivo supera los 25 MB");
    assert_eq!(cuerpo["code"], "archivo_grande");
}

#[tokio::test]
async fn la_cuota_agotada_es_507_sin_espacio() {
    let (backend, app) = app_con_cuota();
    let (base, _server) = levantar(app).await;

    let formulario = reqwest::multipart::Form::new()
        .part("file", archivo(b"hola", "a.txt", "text/plain"))
        .text("task", "t1");
    let cuerpo = afirmar_error(enviar(&base, "/api/tasks/files", formulario).await, 507).await;
    assert_eq!(
        cuerpo["error"],
        "la organización se quedó sin espacio para archivos: cuota llena"
    );
    assert_eq!(cuerpo["code"], "sin_espacio");
    assert!(backend.subida_avance.lock().expect("avance").is_none());
}
