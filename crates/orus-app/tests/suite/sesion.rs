//! Contrato de la sesión: arranque, restauración, refresh, logout,
//! importación de token, cambio de organización y el flujo de login OAuth.
//!
//! Todo corre contra servidores `TcpListener` locales; nunca se toca la red
//! real ni el perfil de la persona. Las pruebas que comparten
//! `ORUSCRIBE_DATA_DIR` van con `#[serial]`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use orus_agent::CancelToken;
use orus_app::{
    Agent, App, ApprovalQueue, CALLBACK_PATH, ClientProvider, Connector, Conversations, Emisor,
    LOGIN_PORT, SessionError, Status, TurnRunner, Turno, WatchSpawner, login_listener_on,
};
use orus_auth::{FileStore, Store, Token};
use orus_config::Settings;
use orus_core::Message;
use orus_harness::ErrorTurno;
use orus_harness::sessions::{Session, Store as SessionStore, VERSION};
use serial_test::serial;
use tempfile::{TempDir, tempdir};
use tokio::sync::Notify;

use super::soporte::*;

struct WatchSpy {
    starts: Mutex<Vec<u64>>,
    stops: AtomicUsize,
}

impl WatchSpy {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            starts: Mutex::new(Vec::new()),
            stops: AtomicUsize::new(0),
        })
    }

    fn starts(&self) -> Vec<u64> {
        self.starts.lock().unwrap().clone()
    }

    fn stops(&self) -> usize {
        self.stops.load(Ordering::SeqCst)
    }
}

impl WatchSpawner for WatchSpy {
    fn start(&self, generation: u64, _client: Arc<dyn ClientProvider>) {
        self.starts.lock().unwrap().push(generation);
    }

    fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
}

/// Guarda en memoria y puede fallar al guardar: el refresh debe sobrevivir.
struct GuardadoRoto {
    actual: Mutex<Token>,
    save_falla: AtomicBool,
}

#[derive(Clone)]
struct StoreConGuardadoRoto(Arc<GuardadoRoto>);

impl Store for StoreConGuardadoRoto {
    fn save(&self, token: Token) -> Result<(), orus_auth::Error> {
        if self.0.save_falla.load(Ordering::SeqCst) {
            return Err(orus_auth::Error::Unavailable("disco lleno".to_owned()));
        }
        *self.0.actual.lock().unwrap() = token;
        Ok(())
    }

    fn load(&self) -> Result<Token, orus_auth::Error> {
        Ok(self.0.actual.lock().unwrap().clone())
    }

    fn clear(&self) -> Result<(), orus_auth::Error> {
        Ok(())
    }
}

/// Runner vacío: estas pruebas solo necesitan el historial del agente.
struct RunnerMudo;

#[async_trait]
impl TurnRunner for RunnerMudo {
    async fn run(
        &self,
        _: Turno,
        _: &mut Session,
        _: CancelToken,
        _: Emisor,
    ) -> Result<(), ErrorTurno> {
        Ok(())
    }
}

/// Agente con una conversación abierta de la organización anterior.
fn agente_con_historial(dir: &Path, org_slug: &str) -> (Arc<Agent>, Conversations) {
    let conversaciones = Conversations::with_unscoped_store(SessionStore {
        dir: dir.join("conversations"),
        prefix: "c-".to_owned(),
    });
    conversaciones
        .bind("u1", org_slug)
        .expect("vincular organización");
    let mut sesion = Session {
        version: VERSION,
        id: "101".to_owned(),
        owner_id: String::new(),
        org_slug: String::new(),
        title: String::new(),
        cwd: String::new(),
        model: "modelo".to_owned(),
        created: Utc::now(),
        updated: Utc::now(),
        messages: vec![Message {
            role: "user".to_owned(),
            content: "secreto de la org vieja".to_owned(),
            ..Message::default()
        }],
        tokens_in: 0,
        tokens_out: 0,
        cost_usd: 0.0,
    };
    conversaciones
        .save(&mut sesion)
        .expect("guardar la conversación");
    let agent = Arc::new(Agent::new(
        conversaciones.clone(),
        Arc::new(ApprovalQueue::new()),
        Arc::new(RunnerMudo),
    ));
    agent
        .open_conversation("101")
        .expect("abrir la conversación");
    assert!(!agent.history().is_empty(), "la prueba necesita historial");
    (agent, conversaciones)
}

#[tokio::test]
async fn sin_sesion_queda_logueado_sin_llamar_a_la_red() {
    let dir = tempdir().unwrap();
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::rechaza();
    let app = app(&dir, &connector, &refresh);

    assert!(matches!(app.client().await, Err(SessionError::LoggedOut)));

    app.boot();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(app.status(), Status::LoggedOut);
    assert_eq!(connector.calls(), 0);
    assert_eq!(refresh.calls(), 0);
}

#[tokio::test]
async fn cliente_valido_se_cachea_y_el_vencido_se_renueva() {
    let dir = tempdir().unwrap();
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::new(Ok(token("nuevo", 1, "r2")));
    file_store(&dir).save(token("vigente", 1, "")).unwrap();
    let app = app(&dir, &connector, &refresh);

    app.client().await.expect("primera conexión");
    app.client().await.expect("cliente cacheado");
    assert_eq!(connector.calls(), 1);
    assert_eq!(refresh.calls(), 0);
    assert_eq!(app.status(), Status::Ready);

    file_store(&dir).save(token("viejo", -1, "r1")).unwrap();
    app.client().await.expect("reconexión");
    assert_eq!(connector.calls(), 2);
    assert_eq!(refresh.calls(), 1);
    assert_eq!(file_store(&dir).load().unwrap().access_token, "nuevo");
    assert_eq!(app.status(), Status::Ready);
}

#[tokio::test]
async fn refresh_rechazado_deja_logged_out_y_borra_el_token() {
    let dir = tempdir().unwrap();
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::rechaza();
    file_store(&dir).save(token("viejo", 1, "")).unwrap();
    let app = app(&dir, &connector, &refresh);
    app.client().await.expect("conexión inicial");
    file_store(&dir).save(token("viejo", -1, "r1")).unwrap();

    assert!(matches!(
        app.client().await,
        Err(SessionError::RefreshRejected)
    ));
    assert_eq!(app.status(), Status::LoggedOut);
    assert_eq!(refresh.calls(), 1);
    assert!(matches!(
        file_store(&dir).load(),
        Err(orus_auth::Error::NoSession)
    ));
    assert!(matches!(app.client().await, Err(SessionError::LoggedOut)));
}

#[tokio::test]
async fn fallo_al_guardar_la_renovacion_mantiene_la_sesion_en_memoria() {
    let store = StoreConGuardadoRoto(Arc::new(GuardadoRoto {
        actual: Mutex::new(token("vigente", 1, "r1")),
        save_falla: AtomicBool::new(false),
    }));
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::new(Ok(token("nuevo", 1, "r2")));
    let app = App::new(
        Box::new(store.clone()),
        Settings::default(),
        connector.clone(),
        refresh.clone(),
    );
    app.client().await.expect("conexión inicial");
    assert_eq!(app.status(), Status::Ready);

    *store.0.actual.lock().unwrap() = token("viejo", -1, "r1");
    store.0.save_falla.store(true, Ordering::SeqCst);
    app.client().await.expect("la renovación sigue en memoria");
    assert_eq!(app.status(), Status::Ready);
}

#[tokio::test]
async fn boot_restaura_y_reintenta_los_fallos_transitorios() {
    let dir = tempdir().unwrap();
    let connector = FakeConnector::con_fallos(2);
    let refresh = FakeRefresh::rechaza();
    file_store(&dir).save(token("vigente", 1, "")).unwrap();
    let app = app(&dir, &connector, &refresh);

    app.boot();
    esperar(&app, Status::Ready).await;

    assert_eq!(connector.calls(), 3);
    assert!(app.me().is_some());
}

#[tokio::test]
async fn boot_para_en_refresh_rechazado() {
    let dir = tempdir().unwrap();
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::rechaza();
    file_store(&dir).save(token("viejo", -1, "r1")).unwrap();
    let app = app(&dir, &connector, &refresh);

    app.boot();
    esperar(&app, Status::LoggedOut).await;
    // Un ciclo de reintento ya habría vuelto a pedir el refresh.
    tokio::time::sleep(Duration::from_millis(20)).await;

    assert_eq!(refresh.calls(), 1);
    assert_eq!(connector.calls(), 0);
    assert!(matches!(
        file_store(&dir).load(),
        Err(orus_auth::Error::NoSession)
    ));
}

#[tokio::test]
#[serial]
async fn logout_preserva_las_conversaciones_y_detiene_el_timbre() {
    let dir = tempdir().unwrap();
    let datos = tempdir().unwrap();
    let datos_path = datos.path().to_str().expect("ruta utf-8").to_owned();
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::rechaza();

    temp_env::async_with_vars([("ORUSCRIBE_DATA_DIR", Some(datos_path.as_str()))], async {
        file_store(&dir).save(token("vigente", 1, "")).unwrap();
        let spy = WatchSpy::new();
        let conversaciones = Arc::new(Conversations::new());
        let app = app(&dir, &connector, &refresh)
            .with_watch_spawner(spy.clone())
            .with_conversations(conversaciones.clone());
        let carpeta = orus_app::conversations_dir();
        fs::create_dir_all(&carpeta).unwrap();
        let archivo = carpeta.join("c-1.json");
        fs::write(&archivo, b"{}").unwrap();

        app.client().await.expect("conexión");
        app.logout().expect("logout");

        assert_eq!(app.status(), Status::LoggedOut);
        assert_eq!(spy.stops(), 1, "logout no detuvo el timbre");
        assert!(
            !archivo.exists(),
            "logout dejó el archivo en la carpeta global"
        );
        conversaciones.bind("u1", "mismo").unwrap();
        assert!(
            conversaciones.current_store().path("1").unwrap().exists(),
            "logout borró la conversación guardada"
        );
        assert!(matches!(
            file_store(&dir).load(),
            Err(orus_auth::Error::NoSession)
        ));
    })
    .await;
}

#[tokio::test]
async fn import_token_guarda_y_rechaza_los_vacios() {
    let dir = tempdir().unwrap();
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::rechaza();
    let app = app(&dir, &connector, &refresh);

    for vacio in ["", "   ", "\t\n "] {
        let error = app.import_token(vacio).await.expect_err("token vacío");
        assert_eq!(error.to_string(), "el token está vacío");
    }
    assert_eq!(connector.calls(), 0);
    assert_eq!(app.status(), Status::LoggedOut);

    app.import_token(" token-importado ")
        .await
        .expect("importa el token");
    assert_eq!(app.status(), Status::Ready);
    assert!(app.me().is_some());
    let guardado = file_store(&dir).load().expect("token guardado");
    assert_eq!(guardado.access_token, "token-importado");
    assert_eq!(guardado.token_type, "Bearer");
    app.client().await.expect("cliente listo");
    assert_eq!(connector.calls(), 1);
}

#[tokio::test]
#[serial]
async fn connect_adopta_el_slug_del_servidor() {
    let dir = tempdir().unwrap();
    let datos = tempdir().unwrap();
    let datos_path = datos.path().to_str().expect("ruta utf-8").to_owned();
    let connector = FakeConnector::con_me_fijo("nuevo");
    let refresh = FakeRefresh::rechaza();
    file_store(&dir).save(token("vigente", 1, "")).unwrap();

    temp_env::async_with_vars([("ORUSCRIBE_DATA_DIR", Some(datos_path.as_str()))], async {
        let app = App::new(
            Box::new(file_store(&dir)),
            Settings {
                org_slug: "viejo".to_owned(),
                ..Settings::default()
            },
            connector.clone(),
            refresh.clone(),
        );
        app.client().await.expect("conexión con el slug viejo");
        assert_eq!(orus_config::load().org_slug, "nuevo");

        let siguiente = App::new(
            Box::new(file_store(&dir)),
            orus_config::load(),
            connector.clone(),
            refresh.clone(),
        );
        siguiente.client().await.expect("siguiente apertura");
    })
    .await;

    // #125: la primera conexión se reabre con el slug que respondió get_me;
    // la apertura siguiente ya nace con ese slug.
    assert_eq!(
        connector.slugs(),
        vec!["viejo".to_owned(), "nuevo".to_owned(), "nuevo".to_owned()]
    );
}

#[tokio::test]
async fn logout_durante_conexion_no_repone_cliente_revocado() {
    let dir = tempdir().unwrap();
    file_store(&dir).save(token("viejo", 1, "")).unwrap();
    let entrado = Arc::new(Notify::new());
    let suelta = Arc::new(Notify::new());
    struct ConnectorBloqueado {
        entrado: Arc<Notify>,
        suelta: Arc<Notify>,
    }
    #[async_trait]
    impl Connector for ConnectorBloqueado {
        async fn open(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<Arc<dyn orus_app::Backend>, SessionError> {
            self.entrado.notify_one();
            self.suelta.notified().await;
            Ok(Arc::new(FakeBackend::default()))
        }
    }
    let connector: Arc<dyn Connector> = Arc::new(ConnectorBloqueado {
        entrado: entrado.clone(),
        suelta: suelta.clone(),
    });
    let spy = WatchSpy::new();
    let app = App::new(
        Box::new(file_store(&dir)),
        Settings::default(),
        connector,
        FakeRefresh::rechaza(),
    )
    .with_watch_spawner(spy.clone());

    let mut conexion = Box::pin(app.client());
    tokio::select! {
        _ = entrado.notified() => {}
        _ = &mut conexion => panic!("el cliente terminó antes de abrir la conexión"),
    }
    app.logout().expect("logout durante la conexión");
    suelta.notify_one();

    assert!(matches!(conexion.await, Err(SessionError::LoggedOut)));
    assert_eq!(app.status(), Status::LoggedOut);
    assert!(
        spy.starts().is_empty(),
        "la conexión en vuelo repuso el cliente tras el logout"
    );
    assert!(matches!(
        file_store(&dir).load(),
        Err(orus_auth::Error::NoSession)
    ));
}

/// #78: importar un token de otra organización no puede llevarse la
/// conversación anterior: el historial de la org vieja viajaría a la nueva.
#[tokio::test]
#[serial]
async fn import_token_cambio_org_limpia_conversacion() {
    let dir = tempdir().unwrap();
    let datos = tempdir().unwrap();
    let datos_path = datos.path().to_str().expect("ruta utf-8").to_owned();
    let connector = FakeConnector::con_me_fijo("nuevo");
    let refresh = FakeRefresh::rechaza();

    temp_env::async_with_vars([("ORUSCRIBE_DATA_DIR", Some(datos_path.as_str()))], async {
        let (agent, conversaciones) = agente_con_historial(datos.path(), "viejo");
        let generacion = agent.generation();
        let app = App::new(
            Box::new(file_store(&dir)),
            Settings {
                org_slug: "viejo".to_owned(),
                ..Settings::default()
            },
            connector.clone(),
            refresh,
        )
        .with_agent(agent.clone())
        .with_conversations(Arc::new(conversaciones.clone()));

        app.import_token("token-nuevo")
            .await
            .expect("importa el token");

        assert!(
            agent.history().is_empty(),
            "el historial de la org vieja viajó a la nueva"
        );
        assert_eq!(agent.conversation_id(), None);
        assert!(agent.generation() > generacion, "el agente no se reinició");
        assert!(
            conversaciones.list().unwrap().is_empty(),
            "la organización nueva ve el historial anterior"
        );
        conversaciones.bind("u1", "viejo").unwrap();
        assert_eq!(
            conversaciones.list().unwrap().len(),
            1,
            "cambiar de organización borró el historial anterior"
        );
    })
    .await;
}

/// #78 también en la restauración: `connect` cambia el slug cuando el
/// servidor manda otro y debe limpiar igual que el import.
#[tokio::test]
#[serial]
async fn connect_cambio_org_limpia_conversacion() {
    let dir = tempdir().unwrap();
    let datos = tempdir().unwrap();
    let datos_path = datos.path().to_str().expect("ruta utf-8").to_owned();
    let connector = FakeConnector::con_me_fijo("nuevo");
    let refresh = FakeRefresh::rechaza();
    file_store(&dir).save(token("vigente", 1, "")).unwrap();

    temp_env::async_with_vars([("ORUSCRIBE_DATA_DIR", Some(datos_path.as_str()))], async {
        let (agent, conversaciones) = agente_con_historial(datos.path(), "viejo");
        let app = App::new(
            Box::new(file_store(&dir)),
            Settings {
                org_slug: "viejo".to_owned(),
                ..Settings::default()
            },
            connector.clone(),
            refresh,
        )
        .with_agent(agent.clone())
        .with_conversations(Arc::new(conversaciones.clone()));

        app.client().await.expect("conexión con el slug viejo");

        assert!(
            agent.history().is_empty(),
            "el historial de la org vieja viajó a la nueva"
        );
        assert_eq!(agent.conversation_id(), None);
        assert!(
            conversaciones.list().unwrap().is_empty(),
            "la organización nueva ve el historial anterior"
        );
        conversaciones.bind("u1", "viejo").unwrap();
        assert_eq!(
            conversaciones.list().unwrap().len(),
            1,
            "reconectar en otra organización borró el historial anterior"
        );
    })
    .await;
}

/// Cambiar a la misma organización no borra nada.
#[tokio::test]
#[serial]
async fn import_token_misma_org_conserva_conversacion() {
    let dir = tempdir().unwrap();
    let datos = tempdir().unwrap();
    let datos_path = datos.path().to_str().expect("ruta utf-8").to_owned();
    let connector = FakeConnector::new();
    let refresh = FakeRefresh::rechaza();

    temp_env::async_with_vars([("ORUSCRIBE_DATA_DIR", Some(datos_path.as_str()))], async {
        let (agent, conversaciones) = agente_con_historial(datos.path(), "mismo");
        let app = App::new(
            Box::new(file_store(&dir)),
            Settings {
                org_slug: "mismo".to_owned(),
                ..Settings::default()
            },
            connector.clone(),
            refresh,
        )
        .with_agent(agent.clone())
        .with_conversations(Arc::new(conversaciones.clone()));

        app.import_token("token").await.expect("importa el token");

        assert!(
            !agent.history().is_empty(),
            "la misma org no debe borrar la conversación"
        );
        assert_eq!(conversaciones.list().unwrap().len(), 1);
        assert_eq!(conversaciones.load("101").unwrap().messages.len(), 1);
    })
    .await;
}

// ------------------------------------------------------------------
// Login OAuth: callback loopback, registro del cliente y canje.
// ------------------------------------------------------------------

fn app_con(dir: &TempDir, connector: &Arc<FakeConnector>, settings: Settings) -> App {
    let mut app = App::new(
        Box::new(file_store(dir)),
        settings,
        connector.clone(),
        FakeRefresh::rechaza(),
    );
    app.set_connect_backoff(Duration::from_millis(1));
    app
}

fn listener_de_prueba() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("puerto libre");
    let puerto = listener.local_addr().expect("dirección local").port();
    let redirect = format!("http://127.0.0.1:{puerto}{CALLBACK_PATH}");
    (listener, redirect)
}

fn listener_fijo(
    listener: TcpListener,
    redirect: String,
) -> impl Fn() -> std::io::Result<(TcpListener, String)> + Send + Sync {
    let celda = Arc::new(Mutex::new(Some((listener, redirect))));
    move || {
        celda
            .lock()
            .expect("el candado del listener")
            .take()
            .ok_or_else(|| std::io::Error::other("el listener de prueba ya se usó"))
    }
}

fn aceptar(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    listener.set_nonblocking(true).expect("modo no bloqueante");
    let inicio = Instant::now();
    loop {
        match listener.accept() {
            Ok(par) => {
                par.0.set_nonblocking(false).expect("modo bloqueante");
                return par;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    inicio.elapsed() < Duration::from_secs(10),
                    "el servidor de prueba no recibió la petición"
                );
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept: {error}"),
        }
    }
}

fn leer_peticion(flujo: &mut TcpStream) -> String {
    flujo
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("tiempo de lectura");
    let mut lector = BufReader::new(flujo.try_clone().expect("clona el socket"));
    let mut cabeza = String::new();
    let mut largo = 0;
    loop {
        let mut linea = String::new();
        if lector.read_line(&mut linea).expect("lee la cabeza") == 0 {
            break;
        }
        if linea == "\r\n" || linea == "\n" {
            break;
        }
        if let Some(valor) = linea.to_ascii_lowercase().strip_prefix("content-length:") {
            largo = valor.trim().parse().expect("largo del cuerpo");
        }
        cabeza.push_str(&linea);
    }
    let mut cuerpo = vec![0; largo];
    lector.read_exact(&mut cuerpo).expect("lee el cuerpo");
    format!("{cabeza}\r\n{}", String::from_utf8_lossy(&cuerpo))
}

fn escribir_respuesta(flujo: &mut TcpStream, estado: u16, tipo: &str, cuerpo: &str) {
    let razon = match estado {
        200 => "OK",
        201 => "Created",
        _ => "Error",
    };
    let respuesta = format!(
        "HTTP/1.1 {estado} {razon}\r\nContent-Type: {tipo}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{cuerpo}",
        cuerpo.len()
    );
    flujo
        .write_all(respuesta.as_bytes())
        .expect("escribe la respuesta");
}

fn responder_oauth(base: &str, peticion: &str) -> (u16, &'static str, String) {
    let primera = peticion.lines().next().unwrap_or_default();
    let objetivo = primera.split_whitespace().nth(1).unwrap_or_default();
    let ruta = objetivo.split('?').next().unwrap_or_default();
    match ruta {
        "/.well-known/oauth-authorization-server" => (
            200,
            "application/json",
            format!(
                r#"{{"authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register"}}"#
            ),
        ),
        "/register" => (201, "application/json", r#"{"client_id":"nuevo"}"#.to_owned()),
        "/token" => (
            200,
            "application/json",
            r#"{"access_token":"acceso","refresh_token":"refresco","token_type":"bearer","scope":"openid","expires_in":3600}"#
                .to_owned(),
        ),
        _ => (404, "text/plain; charset=utf-8", "404".to_owned()),
    }
}

struct ServidorOAuth {
    base: String,
    peticiones: Arc<Mutex<Vec<String>>>,
    hilo: Option<thread::JoinHandle<()>>,
}

impl ServidorOAuth {
    fn nuevo(esperadas: usize) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("puerto libre");
        let base = format!("http://{}", listener.local_addr().expect("dirección local"));
        let base_hilo = base.clone();
        let peticiones = Arc::new(Mutex::new(Vec::new()));
        let registro = Arc::clone(&peticiones);
        let hilo = thread::spawn(move || {
            for _ in 0..esperadas {
                let (mut flujo, _) = aceptar(&listener);
                let peticion = leer_peticion(&mut flujo);
                let (estado, tipo, cuerpo) = responder_oauth(&base_hilo, &peticion);
                escribir_respuesta(&mut flujo, estado, tipo, &cuerpo);
                registro.lock().expect("el registro").push(peticion);
            }
        });
        Self {
            base,
            peticiones,
            hilo: Some(hilo),
        }
    }

    fn base(&self) -> &str {
        &self.base
    }

    fn esperar(&mut self) -> Vec<String> {
        self.hilo
            .take()
            .expect("el hilo del servidor")
            .join()
            .expect("el servidor termina");
        self.peticiones.lock().expect("las peticiones").clone()
    }
}

#[test]
fn login_falls_back_to_ephemeral_port() {
    assert_eq!(LOGIN_PORT, 47823);
    let ocupado = TcpListener::bind(("127.0.0.1", 0)).expect("puerto ocupado");
    let puerto_ocupado = ocupado.local_addr().expect("dirección").port();

    let (listener, redirect) = login_listener_on(puerto_ocupado).expect("respaldo efímero");
    let puerto = listener.local_addr().expect("dirección").port();

    assert_ne!(puerto, puerto_ocupado);
    assert!(redirect.ends_with(CALLBACK_PATH), "{redirect}");
    assert!(redirect.contains(&format!(":{puerto}")), "{redirect}");
}

#[test]
fn finish_login_saves_and_connects() {
    let dir = tempdir().expect("carpeta temporal");
    let connector = FakeConnector::new();
    let mut servidor = ServidorOAuth::nuevo(3);
    let (listener, redirect) = listener_de_prueba();
    let mut app = app_con(&dir, &connector, Settings::default());
    app.set_login_issuer(servidor.base().to_owned());
    app.set_login_listener(listener_fijo(listener, redirect));
    app.set_save_client(|id, uri| {
        Ok(Settings {
            client_id: id,
            redirect_uri: uri,
            ..Settings::default()
        })
    });

    let url = app.start_login().expect("inicia el login");
    assert_eq!(app.login_status(), Some(Status::Connecting));
    let autorizado = reqwest::Url::parse(&url).expect("URL de autorización");
    let parametro = |clave: &str| {
        autorizado
            .query_pairs()
            .find(|(nombre, _)| nombre == clave)
            .expect("parámetro en la URL")
            .1
            .into_owned()
    };
    let (estado, _, cuerpo) = pedir(&format!(
        "{}?code=codigo&state={}",
        parametro("redirect_uri"),
        parametro("state")
    ));
    assert_eq!(estado, 200);
    assert!(cuerpo.contains("Ya puedes cerrar esta pestaña"));

    let inicio = Instant::now();
    while (app.status() != Status::Ready || app.login_status().is_some())
        && inicio.elapsed() < Duration::from_secs(5)
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.status(), Status::Ready);
    assert!(app.login_status().is_none());

    let guardada = FileStore::from_data_dir(dir.path())
        .load()
        .expect("la sesión quedó guardada");
    assert_eq!(guardada.access_token, "acceso");
    assert_eq!(guardada.refresh_token, "refresco");
    assert_eq!(connector.calls(), 1);
    let peticiones = servidor.esperar();
    assert_eq!(peticiones.len(), 3);
    assert!(
        peticiones[2].starts_with("POST /token"),
        "{}",
        peticiones[2]
    );
}

/// Store que ejecuta el logout justo antes de escribir el token: reproduce la
/// ventana entre el chequeo de cancel y el `save` del canje.
#[derive(Clone)]
struct StoreConLogout {
    file: Arc<FileStore>,
    compartido: Arc<Compartido>,
}

struct Compartido {
    app: OnceLock<App>,
    guardado: AtomicUsize,
}

impl StoreConLogout {
    fn nuevo(dir: &TempDir) -> Self {
        Self {
            file: Arc::new(FileStore::from_data_dir(dir.path())),
            compartido: Arc::new(Compartido {
                app: OnceLock::new(),
                guardado: AtomicUsize::new(0),
            }),
        }
    }

    fn set_app(&self, app: App) {
        let _ = self.compartido.app.set(app);
    }

    fn guardados(&self) -> usize {
        self.compartido.guardado.load(Ordering::SeqCst)
    }
}

impl Store for StoreConLogout {
    fn save(&self, token: Token) -> Result<(), orus_auth::Error> {
        if let Some(app) = self.compartido.app.get() {
            app.logout().expect("logout durante el canje");
        }
        self.file.save(token)?;
        self.compartido.guardado.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn load(&self) -> Result<Token, orus_auth::Error> {
        self.file.load()
    }

    fn clear(&self) -> Result<(), orus_auth::Error> {
        self.file.clear()
    }
}

/// El logout durante el canje no puede dejar el token guardado: la sesión
/// reviviría al próximo arranque.
#[test]
fn logout_durante_canje_no_revive_la_sesion() {
    let dir = tempdir().expect("carpeta temporal");
    let connector = FakeConnector::new();
    let mut servidor = ServidorOAuth::nuevo(3);
    let (listener, redirect) = listener_de_prueba();
    let espia = StoreConLogout::nuevo(&dir);
    let mut app = App::new(
        Box::new(espia.clone()),
        Settings::default(),
        connector.clone(),
        FakeRefresh::rechaza(),
    );
    app.set_connect_backoff(Duration::from_millis(1));
    espia.set_app(app.clone());
    app.set_login_issuer(servidor.base().to_owned());
    app.set_login_listener(listener_fijo(listener, redirect));
    app.set_save_client(|id, uri| {
        Ok(Settings {
            client_id: id,
            redirect_uri: uri,
            ..Settings::default()
        })
    });

    let url = app.start_login().expect("inicia el login");
    let autorizado = reqwest::Url::parse(&url).expect("URL de autorización");
    let parametro = |clave: &str| {
        autorizado
            .query_pairs()
            .find(|(nombre, _)| nombre == clave)
            .expect("parámetro en la URL")
            .1
            .into_owned()
    };
    let (estado, _, _) = pedir(&format!(
        "{}?code=codigo&state={}",
        parametro("redirect_uri"),
        parametro("state")
    ));
    assert_eq!(estado, 200);
    assert_eq!(servidor.esperar().len(), 3);

    let inicio = Instant::now();
    while espia.guardados() == 0 && inicio.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(espia.guardados(), 1, "el canje no llegó a guardar");
    assert_eq!(app.status(), Status::LoggedOut, "el logout no corrió");

    let store = FileStore::from_data_dir(dir.path());
    let inicio = Instant::now();
    while store.load().is_ok() && inicio.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        matches!(store.load(), Err(orus_auth::Error::NoSession)),
        "el token sobrevivió al logout: la sesión revive al próximo arranque"
    );
    assert_eq!(connector.calls(), 0, "no debía conectar tras el logout");
}
