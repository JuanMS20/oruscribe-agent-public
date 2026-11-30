//! Contrato del timbre en vivo: bucle, reconexión, backoff y conteos.
//! Todo con dobles; nunca se abre la red real.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use orus_app::{
    BELL_RETRY_LIMIT, Bell, BellConnector, Event, EventSink, RetryLimiter, RingSink, Sleeper,
    WakeTrigger, Watch, backoff_delay,
};
use orus_org::doorbell::{Config, DoorbellError, Event as DoorbellEvent, OnEvent};
use serde_json::json;
use tokio::sync::{Notify, mpsc};

use super::soporte::{FakeBackend, inicio};

struct CampanaFalsa {
    done: Arc<Notify>,
}

#[async_trait]
impl Bell for CampanaFalsa {
    async fn done(&self) {
        self.done.notified().await;
    }

    async fn close(&self) {
        self.done.notify_waiters();
    }
}

struct ConectorFalso {
    on_event: Mutex<Option<OnEvent>>,
    calls: AtomicUsize,
    connected: Notify,
}

impl ConectorFalso {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            on_event: Mutex::new(None),
            calls: AtomicUsize::new(0),
            connected: Notify::new(),
        })
    }

    fn emit(&self, event: DoorbellEvent) {
        let mut on_event = self.on_event.lock().unwrap();
        let on_event = on_event.as_mut().expect("el timbre no está conectado");
        on_event(event);
    }
}

#[async_trait]
impl BellConnector for ConectorFalso {
    async fn connect(&self, _: Config, on_event: OnEvent) -> Result<Box<dyn Bell>, DoorbellError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.on_event.lock().unwrap() = Some(on_event);
        self.connected.notify_one();
        Ok(Box::new(CampanaFalsa {
            done: Arc::new(Notify::new()),
        }))
    }
}

struct SleeperFalso {
    seen: Mutex<Vec<Duration>>,
    started: Notify,
    gate: Option<Arc<Notify>>,
}

impl SleeperFalso {
    fn new(gate: Option<Arc<Notify>>) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            started: Notify::new(),
            gate,
        })
    }

    fn seen(&self) -> Vec<Duration> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl Sleeper for SleeperFalso {
    async fn sleep(&self, duration: Duration) {
        self.seen.lock().unwrap().push(duration);
        self.started.notify_one();
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
    }
}

struct DespertarFalso {
    events: mpsc::UnboundedSender<DoorbellEvent>,
}

#[async_trait]
impl WakeTrigger for DespertarFalso {
    async fn despertar(&self, event: DoorbellEvent) {
        let _ = self.events.send(event);
    }
}

fn despertador() -> (Arc<DespertarFalso>, mpsc::UnboundedReceiver<DoorbellEvent>) {
    let (events, rx) = mpsc::unbounded_channel();
    (Arc::new(DespertarFalso { events }), rx)
}

fn eventos() -> (EventSink, mpsc::UnboundedReceiver<Event>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        Arc::new(move |event| {
            let _ = tx.send(event);
        }),
        rx,
    )
}

fn anillos() -> (RingSink, mpsc::UnboundedReceiver<(Event, Option<String>)>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        Arc::new(move |event, error| {
            let _ = tx.send((event, error));
        }),
        rx,
    )
}

async fn recibir<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("timeout")
        .expect("canal cerrado")
}

async fn cerrar(watch: &Watch, task: tokio::task::JoinHandle<()>) {
    watch.close().await;
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("el bucle no terminó")
        .expect("tarea");
}

/// El limitador permite seis por minuto y después espera; el backoff sube de
/// 5 s a 80 s y se queda ahí.
#[test]
fn limitador_y_backoff_acotado() {
    assert_eq!(BELL_RETRY_LIMIT, 6);
    let now = inicio();
    let mut limiter = RetryLimiter::new(BELL_RETRY_LIMIT, Duration::from_secs(60));
    for _ in 0..BELL_RETRY_LIMIT {
        assert!(limiter.wait(now).is_none());
    }
    assert_eq!(limiter.wait(now), Some(Duration::from_secs(60)));
    assert_eq!(
        limiter.wait(now + chrono::Duration::seconds(30)),
        Some(Duration::from_secs(30))
    );
    assert!(limiter.wait(now + chrono::Duration::seconds(60)).is_none());

    let seconds: Vec<u64> = (0..7)
        .map(|attempt| backoff_delay(attempt).as_secs())
        .collect();
    assert_eq!(seconds, [5, 10, 20, 40, 80, 80, 80]);
}

#[tokio::test]
async fn no_bell_stops_without_retry() {
    let connector = ConectorFalso::new();
    let watch = Arc::new(Watch::new(connector.clone()));
    let client = Arc::new(FakeBackend::default());
    let sleeper = SleeperFalso::new(None);
    let (on_event, mut events) = eventos();
    let (on_ring, mut rings) = anillos();
    let (wake, _woken) = despertador();
    let ctx = watch.begin_watch(1);
    tokio::time::timeout(
        Duration::from_secs(1),
        watch.watch_loop(ctx, 1, client, on_event, on_ring, wake, sleeper.clone()),
    )
    .await
    .expect("el bucle no terminó");
    assert_eq!(connector.calls.load(Ordering::SeqCst), 0);
    assert_eq!(watch.bell_error(), "este cliente no ofrece timbre");
    assert!(events.try_recv().is_err());
    assert!(rings.try_recv().is_err());
    assert!(sleeper.seen().is_empty());
}

#[tokio::test]
async fn ping_emits_and_wakes() {
    let connector = ConectorFalso::new();
    let watch = Arc::new(Watch::new(connector.clone()));
    let client = Arc::new(FakeBackend::con_timbre("http://127.0.0.1:1"));
    let sleeper = SleeperFalso::new(None);
    let (on_event, mut events) = eventos();
    let (on_ring, mut rings) = anillos();
    let (wake, mut woken) = despertador();
    let ctx = watch.begin_watch(1);
    let task = tokio::spawn({
        let watch = watch.clone();
        async move {
            watch
                .watch_loop(ctx, 1, client, on_event, on_ring, wake, sleeper)
                .await;
        }
    });
    tokio::time::timeout(Duration::from_secs(1), connector.connected.notified())
        .await
        .expect("no conectó");
    connector.emit(DoorbellEvent {
        kind: "mention".to_owned(),
        name: "ping".to_owned(),
        raw: json!({ "id": "e1" }),
    });
    let event = recibir(&mut events).await;
    assert_eq!(event.kind, "mention");
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["open"], 0);
    assert_eq!(json["chat"], 0);
    assert!(json.get("at").is_some());
    let (ring, error) = recibir(&mut rings).await;
    assert_eq!(ring.kind, "mention");
    assert!(error.is_none());
    assert_eq!(recibir(&mut woken).await.kind, "mention");
    cerrar(&watch, task).await;
}

/// La campana que se cae una sola vez: el primer `done()` vuelve al instante y
/// el bucle reconecta en vez de quedarse «Conectada» para siempre.
struct ConectorQueCaeUnaVez {
    calls: AtomicUsize,
    connected: Notify,
}

impl ConectorQueCaeUnaVez {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            connected: Notify::new(),
        })
    }
}

struct CampanaCaida;

#[async_trait]
impl Bell for CampanaCaida {
    async fn done(&self) {}
    async fn close(&self) {}
}

#[async_trait]
impl BellConnector for ConectorQueCaeUnaVez {
    async fn connect(&self, _: Config, _: OnEvent) -> Result<Box<dyn Bell>, DoorbellError> {
        let llamada = self.calls.fetch_add(1, Ordering::SeqCst);
        self.connected.notify_one();
        if llamada == 0 {
            Ok(Box::new(CampanaCaida))
        } else {
            Ok(Box::new(CampanaFalsa {
                done: Arc::new(Notify::new()),
            }))
        }
    }
}

#[tokio::test]
async fn un_timbre_que_se_cae_reconecta() {
    let connector = ConectorQueCaeUnaVez::new();
    let watch = Arc::new(Watch::new(connector.clone()));
    let client = Arc::new(FakeBackend::con_timbre("http://127.0.0.1:1"));
    let sleeper = SleeperFalso::new(None);
    let (on_event, _events) = eventos();
    let (on_ring, mut rings) = anillos();
    let (wake, _woken) = despertador();
    let ctx = watch.begin_watch(1);
    let task = tokio::spawn({
        let watch = watch.clone();
        async move {
            watch
                .watch_loop(ctx, 1, client, on_event, on_ring, wake, sleeper)
                .await;
        }
    });

    tokio::time::timeout(Duration::from_secs(1), async {
        while connector.calls.load(Ordering::SeqCst) < 2 {
            connector.connected.notified().await;
        }
    })
    .await
    .expect("el timbre caído no reconectó");

    let (ring, error) = recibir(&mut rings).await;
    assert_eq!(ring.kind, "desconectado");
    assert!(error.is_some(), "el aviso nombra la caída");

    tokio::time::timeout(Duration::from_secs(1), async {
        while !watch.conectado() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("quedó sin conexión después de reconectar");

    cerrar(&watch, task).await;
}
