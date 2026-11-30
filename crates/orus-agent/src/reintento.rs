//! Constantes y espera del reintento HTTP.

use std::time::Duration;

/// El primero y dos reintentos.
pub const MAX_INTENTOS: u32 = 3;

/// Ningún reintento espera más que esto.
pub const ESPERA_MAXIMA: Duration = Duration::from_secs(5);

/// Respeta `Retry-After` cuando el proveedor lo manda en segundos y, si no,
/// espera medio segundo, uno, dos... con tope. El tope evita que un mensaje se
/// quede media hora esperando a un proveedor caído.
///
/// `intento`
/// empieza en 1, como el bucle del contrato.
pub fn espera_reintento(intento: u32, retry_after: Option<&str>) -> Duration {
    if let Some(valor) = retry_after
        && let Ok(segundos) = valor.parse::<u64>()
    {
        return Duration::from_secs(segundos).min(ESPERA_MAXIMA);
    }

    // 500 ms * 2^(intento-1). Con exponente 4 ya son 8 s, más que el tope, así
    // que no hace falta seguir creciendo.
    let exponente = intento.saturating_sub(1).min(4);
    Duration::from_millis(500 * (1u64 << exponente)).min(ESPERA_MAXIMA)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Respeta `Retry-After`, crece con el intento y se corta en el tope.
    #[test]
    fn espera_reintento_y_constantes() {
        for (intento, retry_after, querida) in [
            (1, Some("2"), Duration::from_secs(2)),
            (1, Some("3600"), ESPERA_MAXIMA),
            (1, Some("basura"), Duration::from_millis(500)),
            (1, None, Duration::from_millis(500)),
            (2, None, Duration::from_secs(1)),
            (3, None, Duration::from_secs(2)),
            (4, None, Duration::from_secs(4)),
            (5, None, ESPERA_MAXIMA),
        ] {
            assert_eq!(
                espera_reintento(intento, retry_after),
                querida,
                "intento {intento}, Retry-After {retry_after:?}"
            );
        }
        assert_eq!(MAX_INTENTOS, 3);
        assert_eq!(ESPERA_MAXIMA, Duration::from_secs(5));
    }
}
