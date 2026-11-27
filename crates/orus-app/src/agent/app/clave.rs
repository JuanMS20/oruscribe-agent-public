use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::Secrets;

use crate::agent::secretos::clave_para;

/// La lectura del llavero del sistema es bloqueante (`CredReadW` en Windows):
/// no puede correr en cada sondeo de la vista. Se cachea por identidad del
/// llavero con vigencia corta y se invalida al cambiar la clave (#95).
struct ClaveCacheada {
    secretos: Arc<dyn Secrets>,
    valor: Result<Option<String>, String>,
    leida: Instant,
}

static CACHE_CLAVE: Mutex<Option<ClaveCacheada>> = Mutex::new(None);
const VIGENCIA_CLAVE: Duration = Duration::from_secs(2);

pub(super) fn clave_cacheada(
    secrets: &Arc<dyn Secrets>,
    base: &str,
) -> Result<Option<String>, String> {
    let mut cache = crate::sync::lock(&CACHE_CLAVE);
    if let Some(entrada) = cache.as_ref()
        && Arc::ptr_eq(&entrada.secretos, secrets)
        && entrada.leida.elapsed() < VIGENCIA_CLAVE
    {
        return entrada.valor.clone();
    }
    let valor = clave_para(secrets.as_ref(), base);
    *cache = Some(ClaveCacheada {
        secretos: Arc::clone(secrets),
        valor: valor.clone(),
        leida: Instant::now(),
    });
    valor
}

/// Un cambio de clave invalida el cache de la vista: el próximo sondeo lee
/// el llavero otra vez.
pub(super) fn invalidar_clave_cacheada() {
    *crate::sync::lock(&CACHE_CLAVE) = None;
}
