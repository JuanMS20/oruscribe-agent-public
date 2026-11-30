//! Suite de integración de `orus-api` en un solo binario.
//!
//! Cada archivo de `suite/` conserva sus pruebas como módulo independiente y
//! comparte el fixture de `suite/soporte`.

#[path = "suite/soporte/mod.rs"]
mod soporte;

#[path = "suite/agent.rs"]
mod agent;

#[path = "suite/agent_config.rs"]
mod agent_config;

#[path = "suite/agent_models.rs"]
mod agent_models;

#[path = "suite/agent_pick_folder.rs"]
mod agent_pick_folder;

#[path = "suite/agent_test.rs"]
mod agent_test;

#[path = "suite/agent_voice.rs"]
mod agent_voice;

#[path = "suite/auth.rs"]
mod auth;

#[path = "suite/contrato.rs"]
mod contrato;

#[path = "suite/diagnostics.rs"]
mod diagnostics;

#[path = "suite/events.rs"]
mod events;

#[path = "suite/notes.rs"]
mod notes;

#[path = "suite/settings.rs"]
mod settings;

#[path = "suite/state.rs"]
mod state;

#[path = "suite/ui_autenticada.rs"]
mod ui_autenticada;

#[path = "suite/uploads.rs"]
mod uploads;

#[path = "suite/workspace.rs"]
mod workspace;
