//! Las acciones de la app sobre el agente: configuración, vista, turno y diario.

mod clave;
mod configuracion;
mod mantenimiento;
mod preparacion;

#[cfg(test)]
mod tests;

use std::sync::Arc;

/// La costura que arma un proveedor con la base y la clave. Los tests y O6-08
/// la usan para probar sin salir a la red; sin ella, `agent_test` usa la
/// fábrica real.
pub type ProveedorFn = Arc<
    dyn Fn(&str, &str) -> Result<Arc<dyn orus_agent::Provider>, orus_agent::ProviderError>
        + Send
        + Sync,
>;
