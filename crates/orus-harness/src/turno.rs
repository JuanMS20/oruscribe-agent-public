//! Lo que el borde ya resolvió para un turno.

use std::sync::Arc;

use orus_agent::{Provider, Tool};

/// Lo que el borde ya resolvió para un turno. Es propiedad, no préstamo: el
/// turno corre en otra tarea. La clave ya viene resuelta y el `cwd` ya es
/// absoluto; resolverlos es trabajo del borde.
pub struct Turno {
    pub base_url: String,
    pub modelo: String,
    pub modo: String,
    pub cwd: String,
    /// Todas las carpetas permitidas, en el orden de los ajustes. `cwd` es la
    /// primera cuando existe; sin carpetas se usa la carpeta de datos y no se
    /// cargan instrucciones, skills ni herramientas locales.
    pub folders: Vec<String>,
    /// El cerebro de la organización: no arma herramientas locales, ni lee
    /// instrucciones o skills; su prompt y sus herramientas vienen del servidor
    pub cerebro: bool,
    pub mensaje: String,
    /// Las imágenes ya normalizadas que la persona adjuntó al mensaje. Vacío
    /// es un turno de solo texto.
    pub imagenes: Vec<orus_core::Image>,
    pub clave: String,
    /// Proveedor ya resuelto por el borde; el cerebro de la organización llega
    /// así. Sin él, el arnés construye `OpenAICompat`.
    pub proveedor: Option<Arc<dyn Provider>>,
    /// Programas permitidos para `bash`, en el orden en que los eligió la
    /// persona en Ajustes.
    pub programas: Vec<String>,
    pub max_steps: i64,
    /// Herramientas de la organización, antes que las locales.
    pub org_tools: Vec<Arc<dyn Tool>>,
    /// Aviso de la organización; vacío si no hay nada que avisar.
    pub org_note: String,
    /// Ventana declarada en ajustes; `0` = usar la derivada del modelo.
    pub window_tokens: i64,
    /// Presupuesto total de tokens del turno; `0` = sin límite declarado.
    pub max_tokens: i64,
    /// Tarifa de entrada por millón de tokens; la app estima el costo del turno.
    pub cost_input_per_mtok: f64,
    /// Tarifa de salida por millón de tokens; la app estima el costo del turno.
    pub cost_output_per_mtok: f64,
}
