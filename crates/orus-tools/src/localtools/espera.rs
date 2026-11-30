//! Esperas por latido para las pruebas de corte de procesos.
//!
//! Un proceso vivo reescribe la fecha de la marca periodicamente; uno muerto la
//! deja quieta. Sustituye a los `sleep(4s)` fijos, que alargaban la suite sin
//! probar mas: ahora la prueba mira 500 ms si la marca cambio.

use std::path::Path;
use std::time::{Duration, Instant};

/// Marca el archivo cada 25 ms durante `duracion`. Lo crea al instante para que
/// la prueba tenga una linea base contra la que comparar.
pub(super) fn latir(marca: &Path, duracion: Duration) {
    let inicio = Instant::now();
    loop {
        if let Ok(archivo) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(marca)
        {
            let _ = archivo.set_modified(std::time::SystemTime::now());
        }
        if inicio.elapsed() >= duracion {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Falla si la marca cambia en 500 ms: cualquier proceso que siguiera vivo
/// habria latido. Tambien falla si aparece una marca que antes no existia.
pub(super) fn afirmar_quieta(marca: &Path) {
    let fecha = |ruta: &Path| {
        std::fs::metadata(ruta)
            .and_then(|meta| meta.modified())
            .ok()
    };
    let inicial = fecha(marca);
    let inicio = Instant::now();
    while inicio.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(
            inicial,
            fecha(marca),
            "un proceso sobrevivio y siguio latiendo en {marca:?}"
        );
    }
}
