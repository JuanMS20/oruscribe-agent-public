//! Ejecución de herramientas, aprobación y paralelo.
//!
//! El trait [`Tool`] no recibe contexto (timeout de 60 s y cancelación), así que acá el
//! futuro se corta con `tokio::select!`: un timeout de [`TIEMPO_HERRAMIENTA`] y
//! la espera de [`CancelToken`]. `task` corre un subagente de varios pasos y
//! lleva un plazo más largo ([`FACTOR_TAREA`]). El texto que ve el modelo imita
//! al de una herramienta del contrato que mira su contexto: `error: context deadline
//! exceeded` y `error: context canceled`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use orus_core::ToolCall;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::policy::{Decision, Mode, Risk, decide};
use crate::runner::{
    AllowRuleFn, ApproveFn, CancelToken, EmitFn, HERRAMIENTA_PROPOSE_PLAN, PlanApproveFn, Runner,
    Step, StepKind, Usage,
};
use crate::types::Tool;

/// Lo que una herramienta puede tardar.
const TIEMPO_HERRAMIENTA: Duration = Duration::from_secs(60);

/// Cuánto se multiplica el plazo base para `task`. El subagente corre hasta 8
/// pasos (`DEFAULT_STEPS`) y cada paso es un pedido al modelo, así que un
/// minuto no alcanza: con el plazo base de 60 s son 300 s. Se deriva del plazo
/// base para que una prueba pueda bajarlo sin esperar cinco minutos.
const FACTOR_TAREA: u32 = 5;

/// El nombre de la herramienta que corre un subagente (`subagent.rs`). Se
/// reconoce por nombre porque [`Tool`] no declara su plazo.
const HERRAMIENTA_TAREA: &str = "task";

/// Bytes de la salida de una herramienta que ve el modelo.
const MAX_RESULTADO: usize = 16 << 10;

/// Marca del recorte.
const MARCA_RECORTE: &str = "\n[recortado]";

/// Cuántas herramientas corren a la vez en el camino paralelo.
const MAX_PARALELO: usize = 4;

/// Lo que recibe una llamada que no alcanzó a entrar al paralelo porque la
/// corrida se canceló.
const RESULTADO_CANCELADO: &str = "cancelado por el contexto";

const PLAN_VACIO: &str = "el plan llegó vacío o roto: quiero el objeto {\"plan\":\"...\"}; vuelve a llamar propose_plan con el plan en texto";
const PLAN_RECHAZADO: &str =
    "plan no aprobado: durante el resto de esta ejecución cada escritura pregunta como siempre";
const PLAN_APROBADO: &str = "plan aprobado: lecturas y escrituras corren sin preguntar durante el resto de esta ejecución; ejecutar programas pregunta siempre";
const ARGUMENTOS_INVALIDOS: &str = "argumentos inválidos: no son JSON válido";
const PERMISO_DENEGADO: &str = "permiso denegado";
const TAREA_SIN_TERMINAR: &str = "error: la herramienta no terminó";

/// Lo que necesita una llamada para resolverse sin volver a mirar el `Runner`.
///
/// Copia los `Arc` del runner para que el camino paralelo pueda mover las
/// herramientas a sus tareas. El `Runner` arma uno por turno; los callbacks y
/// el flag del plan son los mismos.
#[derive(Clone)]
pub(crate) struct Despachador {
    herramientas: Vec<Arc<dyn Tool>>,
    modo: Option<Mode>,
    aprobar: Option<ApproveFn>,
    aprobar_plan: Option<PlanApproveFn>,
    regla_permitida: Option<AllowRuleFn>,
    emitir: Option<EmitFn>,
    emitir_mu: Arc<Mutex<()>>,
    plan_aprobado: Arc<AtomicBool>,
    /// Plazo base de una herramienta; `task` usa [`FACTOR_TAREA`] veces este
    /// valor. Es un campo y no una constante para que una prueba lo baje sin
    /// esperar un minuto.
    plazo_herramienta: Duration,
    max_tokens: i64,
    restantes: i64,
}

impl Despachador {
    /// Toma lo que el runner ya tiene. `Runner::run` lo llama una vez por
    /// turno, igual que el contrato consulta los campos en cada llamada.
    pub(crate) fn desde(runner: &Runner) -> Self {
        Self {
            herramientas: runner.tools.clone(),
            modo: runner.mode,
            aprobar: runner.approve.clone(),
            aprobar_plan: runner.plan_approve.clone(),
            regla_permitida: runner.allow_rule.clone(),
            emitir: runner.emit.clone(),
            emitir_mu: Arc::clone(&runner.emitir_mu),
            plan_aprobado: Arc::clone(&runner.plan_aprobado),
            plazo_herramienta: TIEMPO_HERRAMIENTA,
            max_tokens: runner.max_tokens,
            restantes: if runner.max_tokens > 0 {
                runner.max_tokens.saturating_sub(runner.usage.total())
            } else {
                0
            },
        }
    }

    /// Resuelve todas las llamadas de un turno y devuelve un resultado por
    /// llamada, en el orden en que llegaron, junto con el consumo que
    /// reportaron las herramientas (el subagente). `Run`.
    pub(crate) async fn turno(
        &self,
        llamadas: &[ToolCall],
        cancel: &CancelToken,
    ) -> (Vec<String>, Usage) {
        let mut consumo = Usage::default();
        if self.paralelizable(llamadas) {
            let salidas = self.ejecutar_paralelo(llamadas, cancel).await;
            for herramienta in &self.herramientas {
                let propio = herramienta.consumo();
                consumo.prompt = consumo.prompt.saturating_add(propio.prompt);
                consumo.completion = consumo.completion.saturating_add(propio.completion);
            }
            return (salidas, consumo);
        }

        let mut restantes = self.restantes;
        let mut salidas = Vec::with_capacity(llamadas.len());
        for llamada in llamadas {
            if self.max_tokens > 0
                && let Some(herramienta) = self.buscar(&llamada.name)
            {
                herramienta.fijar_presupuesto(restantes);
            }
            salidas.push(self.ejecutar(llamada, cancel).await);
            if let Some(herramienta) = self.buscar(&llamada.name) {
                let propio = herramienta.consumo();
                restantes = restantes.saturating_sub(propio.total()).max(0);
                consumo.prompt = consumo.prompt.saturating_add(propio.prompt);
                consumo.completion = consumo.completion.saturating_add(propio.completion);
            }
        }
        (salidas, consumo)
    }

    /// Dice si TODAS las llamadas del turno corren sin preguntar: al menos
    /// dos, herramientas conocidas de riesgo `read` y con `Decide == Allow`.
    /// Una desconocida no fuerza el camino secuencial porque `ejecutar`
    /// responde "herramienta desconocida" sin pedir permiso.
    /// `paralelizable`.
    fn paralelizable(&self, llamadas: &[ToolCall]) -> bool {
        if llamadas.len() < 2 {
            return false;
        }
        for llamada in llamadas {
            if llamada.name == HERRAMIENTA_TAREA {
                return false;
            }
            let Some(herramienta) = self.buscar(&llamada.name) else {
                continue;
            };
            // Solo lecturas: en autónomo las escrituras también son Allow, y
            // dos escrituras a la misma ruta dejarían de ser deterministas.
            let riesgo = herramienta.risk();
            if riesgo != Some(Risk::Read) || decide(self.modo, riesgo) != Decision::Allow {
                return false;
            }
        }
        true
    }

    /// Corre las llamadas en tareas separadas, con un tope de
    /// [`MAX_PARALELO`], y concatena los resultados en el orden de las
    /// llamadas.
    async fn ejecutar_paralelo(&self, llamadas: &[ToolCall], cancel: &CancelToken) -> Vec<String> {
        let semaforo = Arc::new(Semaphore::new(MAX_PARALELO));
        let mut tareas = JoinSet::new();
        for (indice, llamada) in llamadas.iter().enumerate() {
            let despachador = self.clone();
            let llamada = llamada.clone();
            let cancel = cancel.clone();
            let semaforo = Arc::clone(&semaforo);
            tareas.spawn(async move {
                let permiso = tokio::select! {
                    permiso = semaforo.acquire_owned() => permiso,
                    () = cancel.esperar() => {
                        return (indice, RESULTADO_CANCELADO.to_owned());
                    }
                };
                if permiso.is_err() {
                    return (indice, RESULTADO_CANCELADO.to_owned());
                }
                let salida = despachador.ejecutar(&llamada, &cancel).await;
                (indice, salida)
            });
        }

        let mut salidas: Vec<Option<String>> = vec![None; llamadas.len()];
        while let Some(resultado) = tareas.join_next().await {
            // Una herramienta que entra en pánico no puede dejar el turno sin
            // resultado: la llamada que no volvió recibe un aviso al final.
            if let Ok((indice, salida)) = resultado {
                salidas[indice] = Some(salida);
            }
        }
        salidas
            .into_iter()
            .map(|salida| salida.unwrap_or_else(|| TAREA_SIN_TERMINAR.to_owned()))
            .collect()
    }

    /// Corre una llamada y devuelve el texto que verá el modelo. `ejecutar`
    async fn ejecutar(&self, llamada: &ToolCall, cancel: &CancelToken) -> String {
        if llamada.name == HERRAMIENTA_PROPOSE_PLAN {
            return self.proponer_plan(llamada);
        }
        let Some(herramienta) = self.buscar(&llamada.name) else {
            return self.resultado(
                &llamada.name,
                format!("herramienta desconocida: {}", llamada.name),
            );
        };
        if llamada.invalid_args {
            return self.resultado(&llamada.name, ARGUMENTOS_INVALIDOS.to_owned());
        }
        self.emitir(Step {
            kind: StepKind::ToolCall,
            tool: llamada.name.clone(),
            text: llamada.args.to_string(),
        });
        if !self.permitida(herramienta, llamada) {
            self.emitir(Step {
                kind: StepKind::Denied,
                tool: llamada.name.clone(),
                text: String::new(),
            });
            return PERMISO_DENEGADO.to_owned();
        }

        let plazo = herramienta
            .plazo(&llamada.args)
            .unwrap_or_else(|| self.plazo(&llamada.name));
        let salida = tokio::select! {
            biased;
            () = cancel.esperar() => "error: context canceled".to_owned(),
            resultado = tokio::time::timeout(
                plazo,
                herramienta.run(llamada.args.clone()),
            ) => match resultado {
                Ok(Ok(salida)) => salida,
                Ok(Err(error)) => format!("error: {error}"),
                Err(_vencido) => "error: context deadline exceeded".to_owned(),
            },
        };
        self.resultado(&llamada.name, salida)
    }

    /// Resuelve `propose_plan`: valida el plan, muestra la tarjeta y, con el
    /// sí, abre lecturas y escrituras para el resto del run. Nunca deja pasar
    /// `exec` ni amplía una `Deny`.
    fn proponer_plan(&self, llamada: &ToolCall) -> String {
        let plan = match serde_json::from_value::<ArgumentosPlan>(llamada.args.clone()) {
            Ok(args) if !args.plan.trim().is_empty() => args.plan.trim().to_owned(),
            _ => return self.resultado(HERRAMIENTA_PROPOSE_PLAN, PLAN_VACIO.to_owned()),
        };
        self.emitir(Step {
            kind: StepKind::Plan,
            tool: HERRAMIENTA_PROPOSE_PLAN.to_owned(),
            text: recortar(&plan),
        });
        if !self.preguntar_plan(llamada, &plan) {
            return self.resultado(HERRAMIENTA_PROPOSE_PLAN, PLAN_RECHAZADO.to_owned());
        }
        self.plan_aprobado.store(true, Ordering::SeqCst);
        self.resultado(HERRAMIENTA_PROPOSE_PLAN, PLAN_APROBADO.to_owned())
    }

    /// Decide el sí del plan. `PlanApprove` manda; si no está, el mismo
    /// callback `Approve` recibe el plan crudo. Un fallo al preguntar cuenta
    /// como no.
    fn preguntar_plan(&self, llamada: &ToolCall, plan: &str) -> bool {
        if let Some(aprobar) = &self.aprobar_plan {
            return matches!(aprobar(plan), Ok(true));
        }
        let Some(aprobar) = &self.aprobar else {
            return false;
        };
        // Se pasa el plan crudo, no el JSON del
        // modelo. Un `Value` no puede guardar texto que no sea JSON,
        // así que el equivalente es un `Value::String`.
        let crudo = ToolCall {
            id: llamada.id.clone(),
            name: HERRAMIENTA_PROPOSE_PLAN.to_owned(),
            args: Value::String(plan.to_owned()),
            invalid_args: false,
        };
        matches!(aprobar(&crudo), Ok(true))
    }

    /// Aplica la política. Un fallo al preguntar cuenta como no.
    /// `permitida`.
    fn permitida(&self, herramienta: &Arc<dyn Tool>, llamada: &ToolCall) -> bool {
        let riesgo = herramienta.risk();
        match decide(self.modo, riesgo) {
            Decision::Allow => true,
            Decision::AskUser => {
                // `decide` solo pide confirmación para un riesgo conocido; si
                // llegara `None`, no se abre nada (fail-closed).
                let Some(riesgo) = riesgo else {
                    return false;
                };
                if let Some(regla) = &self.regla_permitida
                    && regla(llamada, riesgo)
                {
                    return true;
                }
                // El plan aprobado abre lecturas y escrituras para lo que
                // queda del run. `exec` nunca se abre: es la única
                // herramienta que puede hacer cualquier cosa. Una `Deny` no
                // llega hasta acá.
                if self.plan_aprobado.load(Ordering::SeqCst) && riesgo != Risk::Exec {
                    return true;
                }
                let Some(aprobar) = &self.aprobar else {
                    return false;
                };
                matches!(aprobar(llamada), Ok(true))
            }
            Decision::Deny => false,
        }
    }

    /// Recorta el texto, lo emite y lo devuelve para el modelo.
    /// `resultado`.
    fn resultado(&self, herramienta: &str, texto: String) -> String {
        let texto = recortar(&texto);
        self.emitir(Step {
            kind: StepKind::ToolResult,
            tool: herramienta.to_owned(),
            text: texto.clone(),
        });
        texto
    }

    /// Cuánto puede tardar esta llamada. `task` lleva [`FACTOR_TAREA`] veces el
    /// plazo base porque adentro corre un subagente de varios pasos; las demás
    /// conservan el plazo base.
    fn plazo(&self, nombre: &str) -> Duration {
        if nombre == HERRAMIENTA_TAREA {
            self.plazo_herramienta.saturating_mul(FACTOR_TAREA)
        } else {
            self.plazo_herramienta
        }
    }

    fn buscar(&self, nombre: &str) -> Option<&Arc<dyn Tool>> {
        self.herramientas
            .iter()
            .find(|herramienta| herramienta.spec().name == nombre)
    }

    fn emitir(&self, paso: Step) {
        emitir(&self.emitir, &self.emitir_mu, paso);
    }
}

/// El argumento de `propose_plan`..
#[derive(Deserialize)]
struct ArgumentosPlan {
    plan: String,
}

/// Bytes del inicio que se conservan al recortar; el resto del tope es cola.
const CABEZA_RECORTE: usize = 4 << 10;

/// Conserva el inicio y el final, que es donde los comandos dejan el error, y
/// marca el corte en frontera de runa.
fn recortar(texto: &str) -> String {
    if texto.len() <= MAX_RESULTADO {
        return texto.to_owned();
    }
    let mut fin_cabeza = CABEZA_RECORTE;
    while !texto.is_char_boundary(fin_cabeza) {
        fin_cabeza -= 1;
    }
    let mut ini_cola = texto.len() - (MAX_RESULTADO - CABEZA_RECORTE);
    while !texto.is_char_boundary(ini_cola) {
        ini_cola += 1;
    }
    let mut salida = String::with_capacity(MAX_RESULTADO + MARCA_RECORTE.len() + 1);
    salida.push_str(&texto[..fin_cabeza]);
    salida.push_str(MARCA_RECORTE);
    salida.push('\n');
    salida.push_str(&texto[ini_cola..]);
    salida
}

/// Deja el historial serializable: argumentos vacíos pasan a `{}` y el JSON
/// roto se marca para no ejecutar la herramienta con datos inventados. El
/// parseo de la respuesta ya deja `invalid_args` en `true`
/// (`openai_stream.rs`); acá se conserva la marca y se normaliza el
/// argumento nulo.
pub(crate) const MAX_LLAMADAS: usize = 64;

pub(crate) fn sanear_llamadas(llamadas: &mut Option<Vec<ToolCall>>) {
    let Some(llamadas) = llamadas else {
        return;
    };
    llamadas.truncate(MAX_LLAMADAS);
    let mut vistos = HashSet::with_capacity(llamadas.len());
    for (indice, llamada) in llamadas.iter_mut().enumerate() {
        if llamada.invalid_args || llamada.args.is_null() {
            llamada.args = json!({});
        }
        if !vistos.insert(llamada.id.clone()) {
            let base = format!("{}_{}", llamada.id, indice);
            let mut candidato = base.clone();
            let mut sufijo = 1;
            while vistos.contains(&candidato) {
                candidato = format!("{base}_{sufijo}");
                sufijo += 1;
            }
            llamada.id = candidato;
            vistos.insert(llamada.id.clone());
        }
    }
}

/// Emite un paso con la misma serialización que usa el runner.
/// `emitir`.
pub(crate) fn emitir(emitir: &Option<EmitFn>, mu: &Mutex<()>, paso: Step) {
    let Some(callback) = emitir else {
        return;
    };
    let _guard = mu
        .lock()
        .unwrap_or_else(|envenenado| envenenado.into_inner());
    callback(paso);
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use orus_core::{Message, ToolCall};
    use serde_json::{Value, json};

    use super::*;
    use crate::error::ProviderError;
    use crate::runner::RunnerError;
    use crate::types::{ChatReply, ChatRequest, Provider, ToolError, ToolSpec};

    /// Responde con un guion y guarda las herramientas ofrecidas en cada
    /// pedido.
    struct ProveedorFalso {
        respuestas: Mutex<VecDeque<ChatReply>>,
        ofertas: Mutex<Vec<Vec<ToolSpec>>>,
        llamadas: AtomicUsize,
    }

    impl ProveedorFalso {
        fn nuevo(respuestas: Vec<ChatReply>) -> Self {
            Self {
                respuestas: Mutex::new(respuestas.into()),
                ofertas: Mutex::new(Vec::new()),
                llamadas: AtomicUsize::new(0),
            }
        }

        fn llamadas(&self) -> usize {
            self.llamadas.load(Ordering::SeqCst)
        }

        fn ofertas(&self) -> Vec<Vec<ToolSpec>> {
            self.ofertas
                .lock()
                .expect("las ofertas del proveedor")
                .clone()
        }
    }

    #[async_trait]
    impl Provider for ProveedorFalso {
        async fn chat(&self, req: ChatRequest) -> Result<ChatReply, ProviderError> {
            self.llamadas.fetch_add(1, Ordering::SeqCst);
            self.ofertas
                .lock()
                .expect("las ofertas del proveedor")
                .push(req.tools);
            self.respuestas
                .lock()
                .expect("el guion del proveedor")
                .pop_front()
                .ok_or_else(|| ProviderError::local("el proveedor falso se quedó sin respuestas"))
        }
    }

    fn como_proveedor(proveedor: &Arc<ProveedorFalso>) -> Arc<dyn Provider> {
        proveedor.clone()
    }

    fn como_tool(herramienta: &Arc<HerramientaFalsa>) -> Arc<dyn Tool> {
        herramienta.clone()
    }

    fn respuesta_texto(texto: &str) -> ChatReply {
        ChatReply {
            message: Message {
                role: "assistant".to_owned(),
                content: texto.to_owned(),
                ..Message::default()
            },
            prompt_tokens: 0,
            completion_tokens: 0,
        }
    }

    fn respuesta_llamada_con(id: &str, nombre: &str, args: Value, invalid_args: bool) -> ChatReply {
        ChatReply {
            message: Message {
                role: "assistant".to_owned(),
                tool_calls: Some(vec![ToolCall {
                    id: id.to_owned(),
                    name: nombre.to_owned(),
                    args,
                    invalid_args,
                }]),
                ..Message::default()
            },
            prompt_tokens: 0,
            completion_tokens: 0,
        }
    }

    fn respuesta_llamada(id: &str, nombre: &str, args: Value) -> ChatReply {
        respuesta_llamada_con(id, nombre, args, false)
    }

    fn respuesta_llamadas(llamadas: Vec<(&str, &str, Value)>) -> ChatReply {
        ChatReply {
            message: Message {
                role: "assistant".to_owned(),
                tool_calls: Some(
                    llamadas
                        .into_iter()
                        .map(|(id, nombre, args)| ToolCall {
                            id: id.to_owned(),
                            name: nombre.to_owned(),
                            args,
                            invalid_args: false,
                        })
                        .collect(),
                ),
                ..Message::default()
            },
            prompt_tokens: 0,
            completion_tokens: 0,
        }
    }

    fn pedido() -> Vec<Message> {
        vec![Message {
            role: "user".to_owned(),
            content: "hola".to_owned(),
            ..Message::default()
        }]
    }

    fn roles(msgs: &[Message]) -> String {
        msgs.iter()
            .map(|mensaje| mensaje.role.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }

    struct Concurrencia {
        activos: Arc<AtomicUsize>,
        maximo: Arc<AtomicUsize>,
        espera: Duration,
    }

    /// Herramienta de prueba con salida fija y contador de ejecuciones.
    struct HerramientaFalsa {
        nombre: String,
        riesgo: Option<Risk>,
        salida: String,
        ejecuciones: AtomicUsize,
        concurrencia: Option<Concurrencia>,
        al_correr: Option<Box<dyn Fn() + Send + Sync>>,
        plazo_propio: Option<Duration>,
    }

    impl HerramientaFalsa {
        fn nueva(nombre: &str, riesgo: Risk, salida: &str) -> Self {
            Self {
                nombre: nombre.to_owned(),
                riesgo: Some(riesgo),
                salida: salida.to_owned(),
                ejecuciones: AtomicUsize::new(0),
                concurrencia: None,
                al_correr: None,
                plazo_propio: None,
            }
        }

        /// Riesgo desconocido: el equivalente Rust del string fuera de la
        /// lista del contrato.
        fn sin_riesgo(mut self) -> Self {
            self.riesgo = None;
            self
        }

        fn lenta(
            mut self,
            espera: Duration,
            activos: Arc<AtomicUsize>,
            maximo: Arc<AtomicUsize>,
        ) -> Self {
            self.concurrencia = Some(Concurrencia {
                activos,
                maximo,
                espera,
            });
            self
        }

        fn al_correr(mut self, al_correr: impl Fn() + Send + Sync + 'static) -> Self {
            self.al_correr = Some(Box::new(al_correr));
            self
        }

        fn con_plazo(mut self, plazo: Duration) -> Self {
            self.plazo_propio = Some(plazo);
            self
        }

        fn ejecuciones(&self) -> usize {
            self.ejecuciones.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl Tool for HerramientaFalsa {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.nombre.clone(),
                description: "prueba".to_owned(),
                schema: json!({"type": "object", "properties": {}}),
            }
        }

        fn risk(&self) -> Option<Risk> {
            self.riesgo
        }

        fn plazo(&self, _args: &Value) -> Option<Duration> {
            self.plazo_propio
        }

        async fn run(&self, _args: Value) -> Result<String, ToolError> {
            self.ejecuciones.fetch_add(1, Ordering::SeqCst);
            if let Some(concurrencia) = &self.concurrencia {
                let activos = concurrencia.activos.fetch_add(1, Ordering::SeqCst) + 1;
                concurrencia.maximo.fetch_max(activos, Ordering::SeqCst);
            }
            if let Some(al_correr) = &self.al_correr {
                al_correr();
            }
            if let Some(concurrencia) = &self.concurrencia {
                tokio::time::sleep(concurrencia.espera).await;
                concurrencia.activos.fetch_sub(1, Ordering::SeqCst);
            }
            Ok(self.salida.clone())
        }
    }

    fn preparar(
        proveedor: &Arc<ProveedorFalso>,
        modo: Mode,
        herramientas: Vec<Arc<dyn Tool>>,
    ) -> Runner {
        let mut runner = Runner::new(como_proveedor(proveedor), "m");
        runner.mode = Some(modo);
        runner.tools = herramientas;
        runner
    }

    type Pasos = Arc<Mutex<Vec<Step>>>;

    fn colector() -> (Pasos, EmitFn) {
        let pasos: Pasos = Arc::new(Mutex::new(Vec::new()));
        let copia = Arc::clone(&pasos);
        let emit: EmitFn = Arc::new(move |paso| copia.lock().expect("los pasos").push(paso));
        (pasos, emit)
    }

    fn tipos(pasos: &Pasos) -> String {
        pasos
            .lock()
            .expect("los pasos")
            .iter()
            .map(|paso| paso.kind.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn ofrece_plan(specs: &[ToolSpec]) -> bool {
        specs
            .iter()
            .any(|spec| spec.name == HERRAMIENTA_PROPOSE_PLAN)
    }

    const PLAN_TEXTO: &str = "1) leo el archivo; 2) lo reescribo con el cambio";

    fn guion_con_plan(herramienta: &str) -> Vec<ChatReply> {
        vec![
            respuesta_llamada("p1", HERRAMIENTA_PROPOSE_PLAN, json!({"plan": PLAN_TEXTO})),
            respuesta_llamada("c1", herramienta, json!({})),
            respuesta_texto("listo"),
        ]
    }

    fn aprobador(respuesta: bool) -> ApproveFn {
        Arc::new(move |_: &ToolCall| -> Result<bool, ToolError> { Ok(respuesta) })
    }

    fn aprobador_de_plan(respuesta: bool) -> PlanApproveFn {
        Arc::new(move |_: &str| -> Result<bool, ToolError> { Ok(respuesta) })
    }

    #[tokio::test]
    async fn llama_herramienta_y_luego_responde() {
        let leer = Arc::new(HerramientaFalsa::nueva("leer", Risk::Read, "contenido"));
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada("c1", "leer", json!({"ruta": "a"})),
            respuesta_texto("listo"),
        ]));
        let (pasos, emit) = colector();
        let mut runner = preparar(&proveedor, Mode::ReadOnly, vec![como_tool(&leer)]);
        runner.emit = Some(emit);

        let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(resultado.is_ok(), "Run falló: {resultado:?}");
        assert_eq!(roles(&hist), "user,assistant,tool,assistant");
        assert_eq!(hist[2].tool_call_id, "c1");
        assert_eq!(hist[2].content, "contenido");
        assert_eq!(hist[3].content, "listo");
        assert_eq!(leer.ejecuciones(), 1);
        assert_eq!(tipos(&pasos), "tool_call,tool_result,answer");
    }

    #[tokio::test]
    async fn herramienta_desconocida() {
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada("c1", "nope", json!({})),
            respuesta_texto("ok"),
        ]));
        let mut runner = preparar(&proveedor, Mode::Autonomous, Vec::new());

        let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(
            resultado.is_ok(),
            "un nombre malo no corta el bucle: {resultado:?}"
        );
        assert_eq!(hist[2].role, "tool");
        assert_eq!(hist[2].content, "herramienta desconocida: nope");
        assert_eq!(hist[3].content, "ok");
    }

    #[tokio::test]
    async fn argumentos_invalidos() {
        let leer = Arc::new(HerramientaFalsa::nueva("leer", Risk::Read, "x"));
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada_con("c1", "leer", json!({}), true),
            respuesta_texto("ok"),
        ]));
        let mut runner = preparar(&proveedor, Mode::Autonomous, vec![como_tool(&leer)]);

        let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(resultado.is_ok(), "Run falló: {resultado:?}");
        assert_eq!(leer.ejecuciones(), 0, "corrió con argumentos inválidos");
        assert_eq!(hist[2].content, "argumentos inválidos: no son JSON válido");
        assert!(
            serde_json::to_value(&hist).is_ok(),
            "el historial debe poder guardarse"
        );
    }

    #[tokio::test]
    async fn denegada_por_solo_lectura() {
        let escribir = Arc::new(HerramientaFalsa::nueva("escribir", Risk::Write, "escrito"));
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada("c1", "escribir", json!({})),
            respuesta_texto("ok"),
        ]));
        let (pasos, emit) = colector();
        let mut runner = preparar(&proveedor, Mode::ReadOnly, vec![como_tool(&escribir)]);
        runner.emit = Some(emit);

        let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(resultado.is_ok(), "Run falló: {resultado:?}");
        assert_eq!(escribir.ejecuciones(), 0);
        assert_eq!(hist[2].content, "permiso denegado");
        assert_eq!(tipos(&pasos), "tool_call,denied,answer");
    }

    #[tokio::test]
    async fn pide_aprobacion_al_escribir() {
        let casos: Vec<(&str, Option<ApproveFn>, bool)> = vec![
            ("el usuario dice no", Some(aprobador(false)), false),
            ("el usuario dice sí", Some(aprobador(true)), true),
            ("sin quien apruebe se niega", None, false),
            (
                "si falla al preguntar, se niega",
                Some(Arc::new(|_: &ToolCall| -> Result<bool, ToolError> {
                    Err(ToolError::Message("la ventana se cerró".to_owned()))
                })),
                false,
            ),
        ];
        for (nombre, aprobar, ejecuta) in casos {
            let escribir = Arc::new(HerramientaFalsa::nueva("escribir", Risk::Write, "escrito"));
            let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
                respuesta_llamada("c1", "escribir", json!({})),
                respuesta_texto("ok"),
            ]));
            let mut runner = preparar(&proveedor, Mode::Ask, vec![como_tool(&escribir)]);
            runner.approve = aprobar;

            let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

            assert!(resultado.is_ok(), "{nombre}: Run falló: {resultado:?}");
            assert_eq!(escribir.ejecuciones(), usize::from(ejecuta), "{nombre}");
            let querido = if ejecuta {
                "escrito"
            } else {
                "permiso denegado"
            };
            assert_eq!(hist[2].content, querido, "{nombre}: resultado");
        }
    }

    #[tokio::test]
    async fn recorta_resultado() {
        for (nombre, salida) in [
            (
                "texto largo",
                format!("{}ERROR-FINAL", "a".repeat(20 << 10)),
            ),
            (
                "letras de dos bytes",
                format!("x{}ERROR-FINAL", "ñ".repeat(10 << 10)),
            ),
        ] {
            let leer = Arc::new(HerramientaFalsa::nueva("leer", Risk::Read, &salida));
            let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
                respuesta_llamada("c1", "leer", json!({})),
                respuesta_texto("ok"),
            ]));
            let mut runner = preparar(&proveedor, Mode::ReadOnly, vec![como_tool(&leer)]);

            let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

            assert!(resultado.is_ok(), "{nombre}: Run falló: {resultado:?}");
            let contenido = &hist[2].content;
            assert!(
                contenido.contains(MARCA_RECORTE),
                "{nombre}: falta la marca de recorte"
            );
            assert!(
                contenido.ends_with("ERROR-FINAL"),
                "{nombre}: el recorte perdió el final, donde está el error"
            );
            assert!(
                contenido.len() <= MAX_RESULTADO + MARCA_RECORTE.len() + 1,
                "{nombre}: el resultado mide {} bytes",
                contenido.len()
            );
        }
    }

    #[tokio::test]
    async fn respeta_cancelacion() {
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let leer = Arc::new(
            HerramientaFalsa::nueva("leer", Risk::Read, "x").al_correr(move || token.cancelar()),
        );
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada("c1", "leer", json!({})),
            respuesta_texto("no debía llegar"),
        ]));
        let mut runner = preparar(&proveedor, Mode::ReadOnly, vec![como_tool(&leer)]);

        let (_, resultado) = runner.run(&pedido(), &cancel).await;

        assert!(matches!(resultado, Err(RunnerError::Cancelado)));
        assert_eq!(proveedor.llamadas(), 1);
    }

    /// Las lecturas corren en paralelo conservando el orden; las escrituras y
    /// cualquier herramienta que pida aprobación van de una en una.
    #[tokio::test]
    async fn concurrencia_segun_riesgo_y_aprobacion() {
        type Caso = (
            &'static str,
            Mode,
            [(&'static str, Risk); 2],
            Option<bool>,
            bool,
        );
        let casos: Vec<Caso> = vec![
            (
                "lecturas en paralelo",
                Mode::ReadOnly,
                [("leer_a", Risk::Read), ("leer_b", Risk::Read)],
                None,
                true,
            ),
            (
                "escrituras en autónomo",
                Mode::Autonomous,
                [("escribir_a", Risk::Write), ("escribir_b", Risk::Write)],
                None,
                false,
            ),
            (
                "la aprobación serializa",
                Mode::Ask,
                [("leer_lenta", Risk::Read), ("escribir", Risk::Write)],
                Some(true),
                false,
            ),
        ];
        for (nombre, modo, herramientas, aprobar, en_paralelo) in casos {
            let activos = Arc::new(AtomicUsize::new(0));
            let maximo = Arc::new(AtomicUsize::new(0));
            let a = Arc::new(
                HerramientaFalsa::nueva(herramientas[0].0, herramientas[0].1, "uno").lenta(
                    Duration::from_millis(30),
                    Arc::clone(&activos),
                    Arc::clone(&maximo),
                ),
            );
            let b = Arc::new(
                HerramientaFalsa::nueva(herramientas[1].0, herramientas[1].1, "dos").lenta(
                    Duration::from_millis(30),
                    Arc::clone(&activos),
                    Arc::clone(&maximo),
                ),
            );
            let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
                respuesta_llamadas(vec![
                    ("1", herramientas[0].0, json!({})),
                    ("2", herramientas[1].0, json!({})),
                ]),
                respuesta_texto("listo"),
            ]));
            let mut runner = preparar(&proveedor, modo, vec![como_tool(&a), como_tool(&b)]);
            if let Some(aprobar) = aprobar {
                runner.approve = Some(aprobador(aprobar));
            }

            let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

            assert!(resultado.is_ok(), "{nombre}: Run falló: {resultado:?}");
            let visto = maximo.load(Ordering::SeqCst);
            if en_paralelo {
                assert!(
                    visto >= 2,
                    "{nombre}: no corrió en paralelo (máximo visto: {visto})"
                );
                let salidas: Vec<&str> = hist
                    .iter()
                    .filter(|mensaje| mensaje.role == "tool")
                    .map(|mensaje| mensaje.content.as_str())
                    .collect();
                assert_eq!(salidas, ["uno", "dos"], "{nombre}: el orden se perdió");
            } else {
                assert!(
                    visto <= 1,
                    "{nombre}: corrió en paralelo (máximo visto: {visto})"
                );
            }
        }
    }

    /// Un plan aprobado abre las escrituras; uno rechazado las deja
    /// preguntando.
    #[tokio::test]
    async fn plan_aprobado_abre_escrituras_y_rechazado_las_deja_preguntando() {
        for (nombre, aprobado) in [("aprobado", true), ("rechazado", false)] {
            let escribir = Arc::new(HerramientaFalsa::nueva("escribir", Risk::Write, "escrito"));
            let proveedor = Arc::new(ProveedorFalso::nuevo(guion_con_plan("escribir")));
            let (pasos, emit) = colector();
            let preguntas = Arc::new(AtomicUsize::new(0));
            let contador = Arc::clone(&preguntas);
            let plan_visto = Arc::new(Mutex::new(String::new()));
            let visto = Arc::clone(&plan_visto);
            let mut runner = preparar(&proveedor, Mode::Ask, vec![como_tool(&escribir)]);
            runner.approve = Some(Arc::new(move |_: &ToolCall| -> Result<bool, ToolError> {
                contador.fetch_add(1, Ordering::SeqCst);
                Ok(false)
            }));
            runner.plan_approve = Some(Arc::new(move |plan: &str| -> Result<bool, ToolError> {
                *visto.lock().expect("el plan visto") = plan.to_owned();
                Ok(aprobado)
            }));
            runner.emit = Some(emit);

            let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

            assert!(resultado.is_ok(), "{nombre}: Run falló: {resultado:?}");
            assert_eq!(escribir.ejecuciones(), usize::from(aprobado), "{nombre}");
            assert_eq!(
                preguntas.load(Ordering::SeqCst),
                usize::from(!aprobado),
                "{nombre}: la escritura preguntó cuando no debía"
            );
            if aprobado {
                assert!(
                    plan_visto
                        .lock()
                        .expect("el plan visto")
                        .contains("reescribo"),
                    "PlanApprove no vio el plan completo"
                );
                assert_eq!(
                    tipos(&pasos),
                    "plan,tool_result,tool_call,tool_result,answer"
                );
            }
        }
    }

    /// Un plan aprobado no abre la ejecución de programas ni salta las
    /// denegaciones de solo lectura.
    #[tokio::test]
    async fn plan_no_abre_exec_ni_salta_solo_lectura() {
        for (nombre, modo, herramienta, riesgo, preguntas, ejecuciones) in [
            (
                "exec pregunta siempre",
                Mode::Ask,
                "ejecutar",
                Risk::Exec,
                1,
                1,
            ),
            (
                "solo lectura sigue denegando",
                Mode::ReadOnly,
                "escribir",
                Risk::Write,
                0,
                0,
            ),
        ] {
            let herramienta = Arc::new(HerramientaFalsa::nueva(herramienta, riesgo, "corrida"));
            let proveedor = Arc::new(ProveedorFalso::nuevo(guion_con_plan(
                herramienta.nombre.as_str(),
            )));
            let preguntas_vistas = Arc::new(AtomicUsize::new(0));
            let contador = Arc::clone(&preguntas_vistas);
            let mut runner = preparar(&proveedor, modo, vec![como_tool(&herramienta)]);
            runner.approve = Some(Arc::new(move |_: &ToolCall| -> Result<bool, ToolError> {
                contador.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }));
            runner.plan_approve = Some(aprobador_de_plan(true));

            let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

            assert!(resultado.is_ok(), "{nombre}: Run falló: {resultado:?}");
            assert_eq!(
                preguntas_vistas.load(Ordering::SeqCst),
                preguntas,
                "{nombre}: preguntas"
            );
            assert_eq!(
                herramienta.ejecuciones(),
                ejecuciones,
                "{nombre}: ejecuciones"
            );
        }
    }

    #[tokio::test]
    async fn plan_vacio_no_abre_nada() {
        let escribir = Arc::new(HerramientaFalsa::nueva("escribir", Risk::Write, "escrito"));
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada("p1", HERRAMIENTA_PROPOSE_PLAN, json!({"plan": "  "})),
            respuesta_llamada("c1", "escribir", json!({})),
            respuesta_texto("listo"),
        ]));
        let preguntas = Arc::new(AtomicUsize::new(0));
        let contador = Arc::clone(&preguntas);
        let plan_preguntado = Arc::new(AtomicUsize::new(0));
        let plan_contador = Arc::clone(&plan_preguntado);
        let mut runner = preparar(&proveedor, Mode::Ask, vec![como_tool(&escribir)]);
        runner.approve = Some(Arc::new(move |_: &ToolCall| -> Result<bool, ToolError> {
            contador.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }));
        runner.plan_approve = Some(Arc::new(move |_: &str| -> Result<bool, ToolError> {
            plan_contador.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }));

        let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(resultado.is_ok(), "Run Falló: {resultado:?}");
        assert_eq!(
            plan_preguntado.load(Ordering::SeqCst),
            0,
            "un plan vacío no se pregunta"
        );
        assert_eq!(preguntas.load(Ordering::SeqCst), 1);
        assert_eq!(escribir.ejecuciones(), 1);
    }

    /// Sin quien apruebe el plan (o si la pregunta falla) no se abre nada.
    #[tokio::test]
    async fn sin_plan_aprobado_no_se_abre_nada() {
        for (nombre, falla_al_preguntar) in
            [("sin quien apruebe", false), ("la pregunta falla", true)]
        {
            let escribir = Arc::new(HerramientaFalsa::nueva("escribir", Risk::Write, "escrito"));
            let proveedor = Arc::new(ProveedorFalso::nuevo(guion_con_plan("escribir")));
            let mut runner = preparar(&proveedor, Mode::Ask, vec![como_tool(&escribir)]);
            if falla_al_preguntar {
                runner.plan_approve = Some(Arc::new(|_: &str| -> Result<bool, ToolError> {
                    Err(ToolError::Message("la ventana se cerró".to_owned()))
                }));
            }

            let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

            assert!(resultado.is_ok(), "{nombre}: Run Falló: {resultado:?}");
            assert_eq!(escribir.ejecuciones(), 0, "{nombre}: escribió");
            assert!(
                !runner.plan_aprobado.load(Ordering::SeqCst),
                "{nombre}: el run quedó marcado como aprobado"
            );
        }
    }

    #[tokio::test]
    async fn plan_llega_crudo_no_json() {
        let plan = Arc::new(Mutex::new(None::<ToolCall>));
        let visto = Arc::clone(&plan);
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada(
                "p1",
                HERRAMIENTA_PROPOSE_PLAN,
                json!({"plan": "Paso 1\nPaso 2 <b>html</b>"}),
            ),
            respuesta_texto("listo"),
        ]));
        let mut runner = preparar(&proveedor, Mode::Ask, Vec::new());
        runner.approve = Some(Arc::new(
            move |llamada: &ToolCall| -> Result<bool, ToolError> {
                *visto.lock().expect("la llamada vista") = Some(llamada.clone());
                Ok(true)
            },
        ));

        let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(resultado.is_ok(), "Run falló: {resultado:?}");
        let visto = plan.lock().expect("la llamada vista").clone();
        let visto = visto.expect("Approve debía recibir el plan");
        assert_eq!(visto.name, HERRAMIENTA_PROPOSE_PLAN);
        assert_eq!(visto.args, json!("Paso 1\nPaso 2 <b>html</b>"));
    }

    #[tokio::test]
    async fn plan_no_abre_riesgo_desconocido() {
        // `Tool::risk()` devuelve `None` para el riesgo desconocido; `Decide`
        // lo niega antes de que el plan aprobado pueda abrir nada
        let misterio =
            Arc::new(HerramientaFalsa::nueva("misterio", Risk::Read, "corrió").sin_riesgo());
        let proveedor = Arc::new(ProveedorFalso::nuevo(guion_con_plan("misterio")));
        let mut runner = preparar(&proveedor, Mode::Ask, vec![como_tool(&misterio)]);
        runner.approve = Some(aprobador(true));
        runner.plan_approve = Some(aprobador_de_plan(true));

        let (hist, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(resultado.is_ok(), "Run Falló: {resultado:?}");
        assert!(
            runner.plan_aprobado.load(Ordering::SeqCst),
            "el plan debía quedar aprobado para probar que no abre el riesgo desconocido"
        );
        assert_eq!(
            misterio.ejecuciones(),
            0,
            "el riesgo desconocido corrió con el plan aprobado"
        );
        assert_eq!(hist[4].content, "permiso denegado");
    }

    /// `propose_plan` solo se ofrece donde puede cambiar una decisión: en modo
    /// preguntar y con alguien que conteste.
    #[tokio::test]
    async fn ofrece_plan_solo_donde_cambia_la_decision() {
        for (nombre, modo, con_approve, con_plan_approve, ofrecido) in [
            ("con quien apruebe", Mode::Ask, true, false, true),
            ("con quien apruebe el plan", Mode::Ask, false, true, true),
            ("sin quien conteste", Mode::Ask, false, false, false),
            (
                "autónomo no cambia nada",
                Mode::Autonomous,
                true,
                false,
                false,
            ),
            (
                "solo lectura no cambia nada",
                Mode::ReadOnly,
                true,
                false,
                false,
            ),
        ] {
            let proveedor = Arc::new(ProveedorFalso::nuevo(vec![respuesta_texto("ok")]));
            let mut runner = preparar(&proveedor, modo, Vec::new());
            if con_approve {
                runner.approve = Some(aprobador(true));
            }
            if con_plan_approve {
                runner.plan_approve = Some(aprobador_de_plan(true));
            }

            let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

            assert!(resultado.is_ok(), "{nombre}: Run Falló: {resultado:?}");
            let ofertas = proveedor.ofertas();
            assert_eq!(
                ofrece_plan(&ofertas[0]),
                ofrecido,
                "{nombre}: propose_plan mal ofrecido"
            );
        }
    }

    #[tokio::test]
    async fn plan_sin_campo_plan_se_rechaza() {
        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada(
                "p1",
                HERRAMIENTA_PROPOSE_PLAN,
                json!({"objetivo": "arreglar"}),
            ),
            respuesta_texto("listo"),
        ]));
        let preguntas = Arc::new(AtomicUsize::new(0));
        let contador = Arc::clone(&preguntas);
        let mut runner = preparar(&proveedor, Mode::Ask, Vec::new());
        runner.plan_approve = Some(Arc::new(move |_: &str| -> Result<bool, ToolError> {
            contador.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }));

        let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;

        assert!(resultado.is_ok(), "Run Falló: {resultado:?}");
        assert_eq!(
            preguntas.load(Ordering::SeqCst),
            0,
            "el plan sin el campo plan no se pregunta"
        );
    }

    /// La aprobación del plan no se filtra a otro runner ni sobrevive a otro
    /// run del mismo runner.
    #[tokio::test]
    async fn plan_grant_no_se_filtra_ni_sobrevive() {
        let escribir = Arc::new(HerramientaFalsa::nueva("escribir", Risk::Write, "escrito"));
        let guion = || guion_con_plan("escribir");
        let proveedor_uno = Arc::new(ProveedorFalso::nuevo(guion()));
        let mut uno = preparar(&proveedor_uno, Mode::Ask, vec![como_tool(&escribir)]);
        uno.approve = Some(aprobador(false));
        uno.plan_approve = Some(aprobador_de_plan(true));

        let (_, resultado) = uno.run(&pedido(), &CancelToken::new()).await;
        assert!(resultado.is_ok(), "run 1 falló: {resultado:?}");
        assert_eq!(escribir.ejecuciones(), 1, "run 1 debía escribir");

        let proveedor_dos = Arc::new(ProveedorFalso::nuevo(guion()));
        let mut dos = preparar(&proveedor_dos, Mode::Ask, vec![como_tool(&escribir)]);
        dos.approve = Some(aprobador(false));
        dos.plan_approve = Some(aprobador_de_plan(false));

        let (_, resultado) = dos.run(&pedido(), &CancelToken::new()).await;
        assert!(resultado.is_ok(), "run 2 falló: {resultado:?}");
        assert_eq!(escribir.ejecuciones(), 1, "run 2 heredó el grant del run 1");

        let proveedor = Arc::new(ProveedorFalso::nuevo(vec![
            respuesta_llamada("p1", HERRAMIENTA_PROPOSE_PLAN, json!({"plan": PLAN_TEXTO})),
            respuesta_llamada("c1", "escribir", json!({})),
            respuesta_texto("listo"),
            respuesta_llamada("c2", "escribir", json!({})),
            respuesta_texto("listo"),
        ]));
        let preguntas = Arc::new(AtomicUsize::new(0));
        let contador = Arc::clone(&preguntas);
        let mut runner = preparar(&proveedor, Mode::Ask, vec![como_tool(&escribir)]);
        runner.approve = Some(Arc::new(move |_: &ToolCall| -> Result<bool, ToolError> {
            contador.fetch_add(1, Ordering::SeqCst);
            Ok(false)
        }));
        runner.plan_approve = Some(aprobador_de_plan(true));

        let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;
        assert!(resultado.is_ok(), "run 1 falló: {resultado:?}");
        assert_eq!(escribir.ejecuciones(), 2, "run 1 debía escribir");

        let (_, resultado) = runner.run(&pedido(), &CancelToken::new()).await;
        assert!(resultado.is_ok(), "run 2 falló: {resultado:?}");
        assert_eq!(
            preguntas.load(Ordering::SeqCst),
            1,
            "la escritura del run 2 no preguntó: heredó el permiso"
        );
        assert_eq!(
            escribir.ejecuciones(),
            2,
            "la escritura del run 2 no corrió"
        );
    }

    fn llamada(id: &str, nombre: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: nombre.to_owned(),
            args: json!({}),
            invalid_args: false,
        }
    }

    /// El plazo de `task` es [`FACTOR_TAREA`] veces el base y aun así no es
    /// infinito; el plazo declarado por la herramienta gana al base y deja
    /// reportar su propio timeout interno antes del reloj externo.
    #[tokio::test]
    async fn plazos_de_las_herramientas() {
        let (tarea, leer) = (
            Arc::new(
                HerramientaFalsa::nueva(HERRAMIENTA_TAREA, Risk::Read, "resumen").lenta(
                    Duration::from_millis(300),
                    Arc::new(AtomicUsize::new(0)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            ),
            Arc::new(
                HerramientaFalsa::nueva("leer", Risk::Read, "contenido").lenta(
                    Duration::from_millis(300),
                    Arc::new(AtomicUsize::new(0)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            ),
        );
        let proveedor = Arc::new(ProveedorFalso::nuevo(Vec::new()));
        let runner = preparar(
            &proveedor,
            Mode::ReadOnly,
            vec![como_tool(&tarea), como_tool(&leer)],
        );
        let mut despachador = Despachador::desde(&runner);
        despachador.plazo_herramienta = Duration::from_millis(100);

        let (salidas, _) = despachador
            .turno(
                &[llamada("1", HERRAMIENTA_TAREA), llamada("2", "leer")],
                &CancelToken::new(),
            )
            .await;

        assert_eq!(
            salidas[0], "resumen",
            "task se cortó con el plazo de las demás herramientas"
        );
        assert_eq!(
            salidas[1], "error: context deadline exceeded",
            "una herramienta normal conserva el plazo base"
        );

        const PARCIAL: &str = "el comando se pasó de 2m0s y se cortó. Salida: ORUS_PARCIAL";
        for (nombre, salida) in [("terminó", "terminó"), ("timeout interno", PARCIAL)] {
            let herramienta = Arc::new(
                HerramientaFalsa::nueva("bash", Risk::Exec, salida)
                    .con_plazo(Duration::from_millis(400))
                    .lenta(
                        Duration::from_millis(200),
                        Arc::new(AtomicUsize::new(0)),
                        Arc::new(AtomicUsize::new(0)),
                    ),
            );
            let runner = preparar(&proveedor, Mode::Autonomous, vec![como_tool(&herramienta)]);
            let mut despachador = Despachador::desde(&runner);
            despachador.plazo_herramienta = Duration::from_millis(50);

            let (salidas, _) = despachador
                .turno(&[llamada("1", "bash")], &CancelToken::new())
                .await;

            assert_eq!(salidas[0], salida, "{nombre}: el plazo propio no ganó");
        }

        let tarea = Arc::new(
            HerramientaFalsa::nueva(HERRAMIENTA_TAREA, Risk::Read, "tarde").lenta(
                Duration::from_millis(700),
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
            ),
        );
        let runner = preparar(&proveedor, Mode::ReadOnly, vec![como_tool(&tarea)]);
        let mut despachador = Despachador::desde(&runner);
        despachador.plazo_herramienta = Duration::from_millis(100);

        let (salidas, _) = despachador
            .turno(&[llamada("1", HERRAMIENTA_TAREA)], &CancelToken::new())
            .await;

        assert_eq!(salidas[0], "error: context deadline exceeded");
    }
}
