use std::collections::HashMap;
use std::sync::Arc;

use orus_agent::{ApproveFn, HERRAMIENTA_PROPOSE_PLAN, PlanApproveFn, Risk};
use orus_core::ToolCall;
use serde_json::Value;

use super::ApproveRiskFn;

/// Aprueba herramientas con la ventana: ella decide con el riesgo real de la
/// llamada. Sin costura se rechaza, que es el valor seguro.
pub(super) fn aprobador_con_externo(
    externo: Option<ApproveRiskFn>,
    riesgos: Arc<HashMap<String, Option<Risk>>>,
) -> ApproveFn {
    Arc::new(move |llamada: &ToolCall| {
        let riesgo = riesgos.get(&llamada.name).copied().flatten();
        match &externo {
            Some(externo) => externo(llamada, riesgo),
            None => Ok(false),
        }
    })
}

/// Aprueba el plan con la ventana. El plan viaja como `ToolCall` de
/// `propose_plan` con riesgo de escritura (O5-07b).
pub(super) fn aprobador_plan_con_externo(externo: Option<ApproveRiskFn>) -> PlanApproveFn {
    Arc::new(move |plan: &str| match &externo {
        Some(externo) => externo(
            &ToolCall {
                name: HERRAMIENTA_PROPOSE_PLAN.to_owned(),
                args: Value::String(plan.to_owned()),
                ..ToolCall::default()
            },
            Some(Risk::Write),
        ),
        None => Ok(false),
    })
}
