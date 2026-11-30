//! Piezas compartidas por los tests de integración de `orus-app`.
//!
//! Un solo `FakeBackend`/`FakeConnector`/`FakeRefresh`, el reloj de prueba y
//! los datos que antes copiaba cada archivo. Los tests inline de `src` no
//! pueden ver este módulo y conservan sus fakes mínimos.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Local, TimeZone, Utc};
use orus_app::{
    App, Backend, ClientProvider, Clock, Connector, Conversations, Refresh, SessionError, Status,
    Turno,
};
use orus_auth::{FileStore, Token};
use orus_config::Settings;
use orus_core::Message;
use orus_harness::sessions::{Session, Store as SessionStore, VERSION};
use orus_org::doorbell::Config as DoorbellConfig;
use orus_org::{JsonObject, Me, MessagesPage, Org, Room, Task, ToolSpec};
use tempfile::TempDir;

/// Backend de prueba: `con_slug` adopta la organización pedida y
/// `con_timbre` publica la base que usa el cerebro de la organización.
#[derive(Clone)]
pub struct FakeBackend {
    pub me: Me,
    pub timbre: Option<DoorbellConfig>,
    pub tasks: Vec<Task>,
    pub rooms: Vec<Room>,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self {
            me: Me {
                user_id: "u1".to_owned(),
                organization: Org {
                    id: "o1".to_owned(),
                    slug: String::new(),
                    name: "Oruscribe".to_owned(),
                },
                ..Me::default()
            },
            timbre: None,
            tasks: Vec::new(),
            rooms: Vec::new(),
        }
    }
}

impl FakeBackend {
    pub fn con_slug(slug: &str) -> Self {
        Self {
            me: Me {
                organization: Org {
                    slug: slug.to_owned(),
                    ..Org::default()
                },
                ..Self::default().me
            },
            ..Self::default()
        }
    }

    pub fn con_timbre(base: &str) -> Self {
        Self {
            timbre: Some(DoorbellConfig {
                supabase_url: base.to_owned(),
                ..DoorbellConfig::default()
            }),
            ..Self::default()
        }
    }
}

#[async_trait]
impl Backend for FakeBackend {
    async fn me(&self) -> Result<Me, SessionError> {
        Ok(self.me.clone())
    }

    async fn tasks(&self) -> Result<Vec<Task>, SessionError> {
        Ok(self.tasks.clone())
    }

    async fn rooms(&self) -> Result<Vec<Room>, SessionError> {
        Ok(self.rooms.clone())
    }

    async fn messages(&self, _: &str, _: i64, _: i64) -> Result<MessagesPage, SessionError> {
        Ok(MessagesPage::default())
    }

    async fn send(&self, _: &str, _: &str, _: &str) -> Result<(), SessionError> {
        Ok(())
    }

    async fn tool_specs(&self) -> Result<Vec<ToolSpec>, SessionError> {
        Ok(Vec::new())
    }

    async fn call_tool(&self, _: &str, _: JsonObject) -> Result<String, SessionError> {
        Ok(String::new())
    }

    async fn doorbell(&self) -> Result<DoorbellConfig, SessionError> {
        self.timbre.clone().ok_or(SessionError::NoDoorbell)
    }
}

#[async_trait]
impl ClientProvider for FakeBackend {
    async fn client(&self) -> Result<Arc<dyn Backend>, SessionError> {
        Ok(Arc::new(self.clone()))
    }
}

/// Conector que cuenta llamadas, anota el slug pedido y falla las primeras
/// `failures` veces. Sin backend fijo adopta el slug; `con_me_fijo` simula un
/// servidor que responde otra organización (#125).
pub struct FakeConnector {
    calls: AtomicUsize,
    failures: usize,
    slugs: Mutex<Vec<String>>,
    backend: Option<FakeBackend>,
    me_fijo: Option<String>,
}

impl FakeConnector {
    pub fn new() -> Arc<Self> {
        Self::con_fallos(0)
    }

    pub fn con_fallos(failures: usize) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            failures,
            slugs: Mutex::new(Vec::new()),
            backend: None,
            me_fijo: None,
        })
    }

    pub fn con_backend(backend: FakeBackend) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            failures: 0,
            slugs: Mutex::new(Vec::new()),
            backend: Some(backend),
            me_fijo: None,
        })
    }

    pub fn con_me_fijo(slug: &str) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            failures: 0,
            slugs: Mutex::new(Vec::new()),
            backend: None,
            me_fijo: Some(slug.to_owned()),
        })
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn slugs(&self) -> Vec<String> {
        self.slugs.lock().unwrap().clone()
    }
}

#[async_trait]
impl Connector for FakeConnector {
    async fn open(
        &self,
        _: &str,
        _: &str,
        org_slug: &str,
    ) -> Result<Arc<dyn Backend>, SessionError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        self.slugs.lock().unwrap().push(org_slug.to_owned());
        if call < self.failures {
            return Err(SessionError::Connect("sin red".to_owned()));
        }
        let backend = match (&self.backend, &self.me_fijo) {
            (Some(backend), _) => backend.clone(),
            (None, Some(slug)) => FakeBackend::con_slug(slug),
            (None, None) => FakeBackend::con_slug(org_slug),
        };
        Ok(Arc::new(backend))
    }
}

/// Refresco de prueba: cuenta llamadas, devuelve `reply` y anota los
/// `client_id` que el flujo de login le entrega.
pub struct FakeRefresh {
    calls: AtomicUsize,
    reply: Result<Token, ()>,
    client_ids: Mutex<Vec<String>>,
}

impl FakeRefresh {
    pub fn new(reply: Result<Token, ()>) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            reply,
            client_ids: Mutex::new(Vec::new()),
        })
    }

    pub fn rechaza() -> Arc<Self> {
        Self::new(Err(()))
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn client_ids(&self) -> Vec<String> {
        self.client_ids.lock().unwrap().clone()
    }
}

#[async_trait]
impl Refresh for FakeRefresh {
    async fn refresh(&self, _: &Token) -> Result<Token, SessionError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.reply
            .clone()
            .map_err(|()| SessionError::RefreshRejected)
    }

    fn set_client_id(&self, client_id: &str) {
        self.client_ids.lock().unwrap().push(client_id.to_owned());
    }
}

/// Reloj controlable para las pruebas de la política de despertar.
pub struct RelojFijo {
    ahora: Mutex<DateTime<Local>>,
}

impl RelojFijo {
    pub fn nuevo(ahora: DateTime<Local>) -> Arc<Self> {
        Arc::new(Self {
            ahora: Mutex::new(ahora),
        })
    }

    pub fn avanzar(&self, cuanto: ChronoDuration) {
        *self.ahora.lock().unwrap() += cuanto;
    }
}

impl Clock for RelojFijo {
    fn now(&self) -> DateTime<Local> {
        *self.ahora.lock().unwrap()
    }
}

pub fn inicio() -> DateTime<Local> {
    Local
        .with_ymd_and_hms(2026, 11, 12, 9, 0, 0)
        .single()
        .unwrap()
}

pub fn token(access: &str, horas: i64, refresh: &str) -> Token {
    Token {
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        token_type: "Bearer".to_owned(),
        scope: String::new(),
        expiry: (Utc::now() + ChronoDuration::hours(horas)).fixed_offset(),
    }
}

/// El cero (`0001-01-01T00:00:00Z`) significa "sin vencimiento".
pub fn token_sin_vencer(access: &str) -> Token {
    Token {
        access_token: access.to_owned(),
        refresh_token: String::new(),
        token_type: "Bearer".to_owned(),
        scope: String::new(),
        expiry: serde_json::from_value(serde_json::json!("0001-01-01T00:00:00Z")).unwrap(),
    }
}

pub fn file_store(dir: &TempDir) -> FileStore {
    FileStore::from_data_dir(dir.path())
}

/// `App` de sesión con backoffs cortos y la organización «mismo».
pub fn app(dir: &TempDir, connector: &Arc<FakeConnector>, refresher: &Arc<FakeRefresh>) -> App {
    let mut app = App::new(
        Box::new(file_store(dir)),
        Settings {
            org_slug: "mismo".to_owned(),
            ..Settings::default()
        },
        connector.clone(),
        refresher.clone(),
    );
    app.set_connect_backoff(Duration::from_millis(1));
    app.set_restore_backoff(Duration::from_millis(1));
    app
}

pub async fn esperar(app: &App, buscado: Status) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.status() != buscado {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("el estado final llegó a tiempo");
}

pub fn conversaciones(dir: &Path) -> Conversations {
    Conversations::with_unscoped_store(SessionStore {
        dir: dir.to_path_buf(),
        prefix: "c-".to_owned(),
    })
}

pub fn mensaje(role: &str, content: &str) -> Message {
    Message {
        role: role.to_owned(),
        content: content.to_owned(),
        ..Message::default()
    }
}

pub fn turno() -> Turno {
    Turno {
        base_url: "http://127.0.0.1:1".to_owned(),
        modelo: "modelo".to_owned(),
        modo: "ask".to_owned(),
        cwd: ".".to_owned(),
        folders: vec![".".to_owned()],
        cerebro: false,
        mensaje: String::new(),
        imagenes: Vec::new(),
        clave: "clave".to_owned(),
        proveedor: None,
        programas: Vec::new(),
        max_steps: 0,
        org_tools: Vec::new(),
        org_note: String::new(),
        window_tokens: 0,
        max_tokens: 0,
        cost_input_per_mtok: 0.0,
        cost_output_per_mtok: 0.0,
    }
}

pub fn sesion(id: &str, titulo: &str) -> Session {
    Session {
        version: VERSION,
        id: id.to_owned(),
        owner_id: String::new(),
        org_slug: String::new(),
        title: titulo.to_owned(),
        cwd: String::new(),
        model: String::new(),
        created: Utc::now(),
        updated: Utc::now(),
        messages: vec![mensaje("user", titulo)],
        tokens_in: 0,
        tokens_out: 0,
        cost_usd: 0.0,
    }
}

pub fn guardar(
    conversaciones: &Conversations,
    id: &str,
    mensajes: Vec<Message>,
    tokens: (i64, i64),
    costo: f64,
    creada: DateTime<Utc>,
) {
    let mut sesion = Session {
        version: VERSION,
        id: id.to_owned(),
        owner_id: String::new(),
        org_slug: String::new(),
        title: String::new(),
        cwd: String::new(),
        model: "modelo".to_owned(),
        created: creada,
        updated: creada,
        messages: mensajes,
        tokens_in: tokens.0,
        tokens_out: tokens.1,
        cost_usd: costo,
    };
    conversaciones.save(&mut sesion).unwrap();
}

/// Escribe un archivo del formato compartido con fecha y título controlados.
pub fn escribir_sesion(dir: &Path, id: &str, title: &str, updated: &str) {
    let json = format!(
        r#"{{"version":{VERSION},"id":"{id}","title":"{title}","created":"{updated}","updated":"{updated}","messages":[{{"Role":"user","Content":"{title}","Images":null,"ToolCalls":null,"ToolCallID":""}}]}}"#
    );
    std::fs::write(dir.join(format!("c-{id}.json")), json).unwrap();
}

/// Hace un GET loopback y devuelve (estado, cabeceras, cuerpo).
pub fn pedir(url: &str) -> (u16, String, String) {
    let resto = url.strip_prefix("http://").expect("URL loopback");
    let (host, ruta) = resto.split_once('/').expect("host y ruta");
    let mut flujo = TcpStream::connect(host).expect("conecta al callback");
    flujo
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("tiempo de lectura");
    write!(
        flujo,
        "GET /{ruta} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .expect("escribe la petición");
    flujo.flush().expect("manda la petición");
    let mut respuesta = String::new();
    flujo
        .read_to_string(&mut respuesta)
        .expect("lee la respuesta");
    let (cabeza, cuerpo) = respuesta.split_once("\r\n\r\n").expect("cabeza y cuerpo");
    let estado = cabeza
        .lines()
        .next()
        .and_then(|linea| linea.split_whitespace().nth(1))
        .and_then(|valor| valor.parse().ok())
        .expect("estado HTTP");
    (estado, cabeza.to_owned(), cuerpo.to_owned())
}
