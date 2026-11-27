use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use orus_agent::{
    AllowRuleFn, EmitFn, HERRAMIENTA_PROPOSE_PLAN, Mode, OnTokenFn, OpenAICompat, Provider, Risk,
    Runner, Step as PasoAgente, StepKind, validar_base,
};
use orus_core::{Event, Message, ToolCall};
use orus_tools::{journal, permissions};

use crate::aprobaciones::{aprobador_con_externo, aprobador_plan_con_externo};
use crate::prompt::{agregar_skills, agregar_subagente, config_local, sistema_del_turno};
use crate::sessions::{Session, Store};
use crate::skills;
use crate::turno::{Toolset, Turno};

use super::{ErrorTurno, TurnoReal, inicio};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
use crate::aprobaciones::{aprobador, aprobador_plan, interpretar_respuesta, texto_prompt_llamada};
#[cfg(test)]
use crate::prompt::prompt_sistema;
#[cfg(test)]
use crate::{ApproveRiskFn, ORG_NOTE_SIN_SESION, instructions, mcptools, sessions};
#[cfg(test)]
use orus_agent::{ApproveFn, CancelToken, Tool};
#[cfg(test)]
use serde_json::Value;

/// Corre el turno con el proveedor real: un turno,
/// un proveedor, las herramientas locales y los eventos del contrato.
///
/// `sesion` llega cargada o nueva desde la CLI; acá se le agrega el mensaje,
/// se reanuda su historial y se guarda aunque el turno falle
/// `guardar` es `None` cuando el borde no persiste.
///
/// `emitir` recibe cada evento en orden; los deltas llegan mientras el
/// proveedor transmite.
pub async fn correr_turno_real<F>(
    turno: &TurnoReal<'_>,
    sesion: &mut Session,
    guardar: Option<&Store>,
    emitir: F,
) -> std::result::Result<(), ErrorTurno>
where
    F: Fn(Event) + Send + Sync + 'static,
{
    Mode::parse(&turno.modo).ok_or_else(|| ErrorTurno::ModoDesconocido(turno.modo.to_owned()))?;
    let proveedor: Arc<dyn Provider> = match &turno.proveedor {
        Some(proveedor) => Arc::clone(proveedor),
        None => Arc::new(OpenAICompat::new(
            validar_base(&turno.base_url)?,
            turno.clave.clone(),
        )?),
    };
    correr_turno_con(
        turno,
        sesion,
        guardar,
        emitir,
        proveedor,
        journal::default_dir(),
    )
    .await
}

/// Como [`correr_turno_real`], con proveedor y diario inyectables para los tests.
pub(super) async fn correr_turno_con<F>(
    turno: &TurnoReal<'_>,
    sesion: &mut Session,
    guardar: Option<&Store>,
    emitir: F,
    proveedor: Arc<dyn Provider>,
    diario_dir: impl AsRef<Path>,
) -> std::result::Result<(), ErrorTurno>
where
    F: Fn(Event) + Send + Sync + 'static,
{
    let modo = Mode::parse(&turno.modo)
        .ok_or_else(|| ErrorTurno::ModoDesconocido(turno.modo.to_owned()))?;
    // El cerebro de la organización trae su prompt y sus herramientas del
    // servidor: el contrato no arma locales, instrucciones ni skills.
    // El contrato descubre instrucciones antes de abrir el diario.
    let sistema = if turno.cerebro {
        String::new()
    } else {
        sistema_del_turno(turno)?
    };
    // Las skills se cargan antes de armar las herramientas locales: sus
    // carpetas entran como raíces de solo lectura, para que el modelo pueda
    // abrir los `references/*.md` que el bloque de la skill le promete.
    let skills = if turno.cerebro || turno.no_skills || turno.folders.is_empty() {
        None
    } else {
        Some(skills::load(Path::new(&turno.cwd), true))
    };
    // Sin carpetas permitidas no hay herramientas locales, y el diario no se
    // abre. Con carpetas permitidas, tanto `Mi clave`
    // como `IA de Oruscribe` pueden usar las herramientas Pi (`read`, `write`,
    // `edit`, `bash`) confinadas a esas carpetas y sujetas a permisos/aprobación.
    let locales = if turno.folders.is_empty() {
        None
    } else {
        let diario = journal::Journal::open(diario_dir)?;
        Some(Arc::new(orus_tools::localtools::Set::new(config_local(
            turno,
            diario,
            skills.as_ref(),
        ))?))
    };
    let mut herramientas = turno.org_tools.clone();
    if let Some(locales) = &locales {
        herramientas.extend(if turno.cerebro {
            locales.tools_pi()
        } else {
            match turno.toolset {
                Toolset::Full => locales.tools(),
                Toolset::Pi => locales.tools_pi(),
            }
        });
    }
    let mut riesgos: HashMap<String, Option<Risk>> = HashMap::new();
    for herramienta in &herramientas {
        riesgos
            .entry(herramienta.spec().name)
            .or_insert_with(|| herramienta.risk());
    }
    // El plan se aprueba con la misma puerta que una escritura.
    riesgos.insert(HERRAMIENTA_PROPOSE_PLAN.to_owned(), Some(Risk::Write));

    if let Some(skills) = &skills {
        agregar_skills(&mut herramientas, &mut riesgos, skills);
    }
    // El subagente se arma con la lista ya filtrada: `task` no está en ella, así
    // que no se delega a sí mismo. El cerebro no lo lleva.
    if !turno.cerebro {
        let _ = agregar_subagente(
            &mut herramientas,
            &mut riesgos,
            Arc::clone(&proveedor),
            &turno.modelo,
            &sistema,
        );
    }
    // La memoria va después del subagente para que `task` no la vea
    // Si el índice no abrió, la CLI no pasa nada.
    if let Some(memoria) = &turno.memoria {
        riesgos.insert(memoria.spec().name.clone(), memoria.risk());
        herramientas.push(Arc::clone(memoria));
    }
    let riesgos = Arc::new(riesgos);
    let emitir = Arc::new(emitir);
    let al_token: OnTokenFn = {
        let emitir = Arc::clone(&emitir);
        Arc::new(move |texto: &str| {
            if !texto.is_empty() {
                emitir(Event::Delta {
                    text: texto.to_owned(),
                });
            }
        })
    };
    let al_paso: EmitFn = {
        let emitir = Arc::clone(&emitir);
        Arc::new(move |paso: PasoAgente| {
            let evento = match paso.kind {
                StepKind::Answer => Event::Answer { text: paso.text },
                StepKind::ToolCall => Event::ToolCall {
                    tool: paso.tool,
                    args: paso.text,
                },
                StepKind::ToolResult => Event::ToolResult {
                    tool: paso.tool,
                    text: paso.text,
                },
                StepKind::Denied => Event::Denied { tool: paso.tool },
                // El contrato no pinta el paso `plan`: no está en
                // el contrato de eventos.
                StepKind::Plan => return,
            };
            emitir(evento);
        })
    };
    let aprobar = aprobador_con_externo(
        turno.approve.clone(),
        Arc::clone(&riesgos),
        turno.yes,
        turno.allow_exec,
        turno.es_tty,
    );
    let aprobar_plan = aprobador_plan_con_externo(turno.approve.clone(), turno.yes, turno.es_tty);
    // Las reglas recordadas se aplican antes de preguntar:
    // el runner no llama a `approve` cuando `allow_rule` responde que sí.
    let regla_permitida: AllowRuleFn = Arc::new(|llamada: &ToolCall, riesgo: Risk| {
        permissions::check(&llamada.name, &llamada.args, riesgo)
    });

    let mut runner = Runner::new(proveedor, turno.modelo.clone());
    runner.system = sistema;
    runner.tools = herramientas;
    runner.mode = Some(modo);
    // El valor por defecto del contrato.
    runner.chat_retries = 1;
    runner.max_steps = turno.max_steps;
    // La ventana del modelo llega al runner para que la compactación y la
    // guardia del 95 % funcionen (#80, issue #93). El cerebro no reporta uso
    // de tokens: su ventana no se puede medir y el presupuesto de caracteres
    // sigue siendo su única red. `max_chars` no tiene fuente declarada en el
    // turno: queda el presupuesto por defecto del runner.
    runner.window_tokens = ventana_del_turno(turno);
    runner.max_tokens = turno.max_tokens;
    runner.approve = Some(aprobar);
    runner.plan_approve = Some(aprobar_plan);
    runner.allow_rule = Some(regla_permitida);
    runner.on_token = Some(al_token);
    runner.emit = Some(al_paso);

    emitir(inicio(turno, &sesion.id));

    sesion.messages.push(Message {
        role: "user".to_owned(),
        content: turno.mensaje.to_owned(),
        // `turno` es `TurnoReal`; `imagenes` llega por `Deref` desde `Turno`.
        images: (!turno.imagenes.is_empty()).then(|| turno.imagenes.clone()),
        ..Message::default()
    });
    let cancel = turno.cancel.clone().unwrap_or_default();
    let (mensajes, resultado) = runner.run(&sesion.messages, &cancel).await;
    let uso = runner.usage;

    // El id se clona antes de reemplazar el historial y guardar: los eventos
    // no pueden compartir el préstamo mutable con `save`.
    let id = sesion.id.clone();
    sesion.messages = mensajes;
    sesion.tokens_in += uso.prompt;
    sesion.tokens_out += uso.completion;
    sesion.model = turno.modelo.to_owned();

    // El contrato guarda si hay historial aunque el turno falle.
    let guardado = match guardar {
        Some(store) if !sesion.messages.is_empty() => {
            store.save(Some(sesion)).map_err(ErrorTurno::Sesiones)
        }
        _ => Ok(()),
    };

    emitir(Event::Usage {
        session: id.clone(),
        prompt_tokens: tokens(uso.prompt),
        completion_tokens: tokens(uso.completion),
        cost_usd: None,
    });

    match (resultado, guardado) {
        (Err(turno), Err(ErrorTurno::Sesiones(sesiones))) => {
            // Ninguno se traga al otro.
            Err(ErrorTurno::TurnoYSesiones { turno, sesiones })
        }
        (Err(turno), _) => Err(turno.into()),
        (Ok(()), guardado) => {
            guardado?;
            emitir(Event::Done { session: id });
            Ok(())
        }
    }
}

/// Los contadores son `i64` en el runner y `u64` en el evento; el contrato omite el
/// cero.
fn tokens(n: i64) -> Option<u64> {
    u64::try_from(n).ok().filter(|&n| n != 0)
}

pub(super) fn ventana_del_turno(turno: &Turno) -> i64 {
    if turno.window_tokens > 0 {
        turno.window_tokens
    } else if turno.cerebro {
        0
    } else {
        ventana_del_modelo(&turno.modelo)
    }
}

/// Ventana de contexto de las familias de modelos con ventana estable y
/// pública. El catálogo (`orus-agent/src/catalog.rs`) todavía no declara
/// ventanas por modelo; mientras lo hace, el arnés declara estas y el resto
/// queda en 0: el comportamiento de siempre (#80, issue #93).
pub(super) fn ventana_del_modelo(modelo: &str) -> i64 {
    let modelo = modelo.trim().to_ascii_lowercase();
    let modelo = modelo.rsplit('/').next().unwrap_or(&modelo);
    if modelo.starts_with("claude") {
        200_000
    } else if modelo.starts_with("gpt-4o") {
        128_000
    } else if modelo.starts_with("gpt-4.1") {
        1_000_000
    } else if modelo.starts_with("gpt-5") {
        400_000
    } else {
        0
    }
}
