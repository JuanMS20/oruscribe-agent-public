//! Suite de integración de `orus-app` en un solo binario.
//!
//! Cada archivo de `suite/` conserva sus pruebas como módulo independiente y
//! comparte las piezas de `suite/soporte`.

#[path = "suite/soporte/mod.rs"]
mod soporte;

#[path = "suite/agent.rs"]
mod agent;

#[path = "suite/agent_conversations.rs"]
mod agent_conversations;

#[path = "suite/agent_org.rs"]
mod agent_org;

#[path = "suite/agent_turno.rs"]
mod agent_turno;

#[path = "suite/approvals.rs"]
mod approvals;

#[path = "suite/callback.rs"]
mod callback;

#[path = "suite/org_switch.rs"]
mod org_switch;

#[path = "suite/sesion.rs"]
mod sesion;

#[path = "suite/wake.rs"]
mod wake;

#[path = "suite/watch.rs"]
mod watch;
