#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use async_trait::async_trait;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use orus_agent::CancelToken;
use orus_core::Image;
use orus_harness::ErrorTurno;
use orus_harness::sessions::{self, Session};

use super::imagenes::{MAX_IMAGEN_BYTES, MAX_IMAGENES, MAX_PREVIEW_BYTES};
use super::validacion::host_de;
use super::*;

struct Nunca;

#[async_trait]
impl TurnRunner for Nunca {
    async fn run(
        &self,
        _: Turno,
        _: &mut Session,
        _: CancelToken,
        _: Emisor,
    ) -> Result<(), ErrorTurno> {
        Ok(())
    }
}

#[test]
fn la_reserva_rechaza_la_segunda_y_el_drop_la_suelta() {
    let (agent, _dir) = agente_de_prueba();

    let primera = agent.reservar().expect("la primera reserva entra");
    assert!(
        matches!(agent.reservar(), Err(AgentError::Busy)),
        "la segunda reserva tiene que dar Busy"
    );

    drop(primera);
    let segunda = agent
        .reservar()
        .expect("el Drop de la reserva tiene que soltarla");
    drop(segunda);
}

#[test]
fn host_de_conserva_puerto_y_minusculas() {
    assert_eq!(host_de("https://API.Ejemplo:443/v1"), "api.ejemplo:443");
    assert_eq!(
        host_de("http://usuario:clave@127.0.0.1:8080/v1"),
        "127.0.0.1:8080"
    );
    assert_eq!(host_de("api.ejemplo/v1"), "");
    assert_eq!(host_de(""), "");
    assert_eq!(
        host_de("https://evil.example\\@good.example/v1"),
        "evil.example:443",
        "la barra invertida no puede esconder el host detrás de un usuario aparente"
    );
}

#[test]
fn agent_input_ausente_y_null_valen_cero() {
    let vacio: AgentInput = serde_json::from_str("{}").expect("{} es un AgentInput");
    assert_eq!(vacio, AgentInput::default());

    let nulo: AgentInput = serde_json::from_str(
        r#"{
                "kind": null, "base_url": null, "model": null, "mode": null,
                "api_key": null, "folders": null, "programs": null,
                "wake_enabled": null, "wake_per_minute": null,
                "wake_per_day": null, "wake_tokens_per_day": null,
                "voice_stt_url": null, "voice_stt_model": null,
                "voice_tts_url": null, "voice_tts_model": null,
                "voice_tts_voice": null
            }"#,
    )
    .expect("todos los campos aceptan null");
    assert_eq!(nulo, AgentInput::default());
}

/// PNG de 1x1 transparente, el archivo real más pequeño que se puede mandar.
const PNG_MINIMO: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgwJ/lU7c5wAAAABJRU5ErkJggg==";

fn error_de_imagenes(resultado: Result<Vec<Image>, AgentError>) -> String {
    match resultado {
        Err(AgentError::Invalid(texto)) => texto,
        otro => panic!("se esperaba Invalid, llegó {otro:?}"),
    }
}

fn imagen_png() -> AgentImage {
    AgentImage {
        mime: "image/png".to_owned(),
        data: PNG_MINIMO.to_owned(),
        preview: String::new(),
    }
}

/// `relleno(n)` del contrato: la firma PNG más `n` bytes de relleno.
fn relleno(n: usize) -> String {
    let mut datos = b"\x89PNG\r\n\x1a\n".to_vec();
    datos.resize(datos.len() + n, 0);
    STANDARD.encode(datos)
}

#[test]
fn normalizar_imagenes_valida_el_contenido() {
    let imagenes = normalizar_imagenes(vec![imagen_png()]).expect("la imagen válida entra");
    assert_eq!(
        imagenes,
        vec![Image {
            mime: "image/png".to_owned(),
            data: PNG_MINIMO.to_owned(),
            preview: String::new(),
        }]
    );

    assert_eq!(
        error_de_imagenes(normalizar_imagenes(vec![AgentImage {
            mime: "image/png".to_owned(),
            data: STANDARD.encode(b"no soy un png"),
            preview: String::new(),
        }])),
        "el archivo no es la imagen que dice ser",
        "un archivo que dice ser PNG pero no lo es debe rechazarse"
    );
    assert_eq!(
        error_de_imagenes(normalizar_imagenes(vec![AgentImage {
            mime: "image/tiff".to_owned(),
            data: PNG_MINIMO.to_owned(),
            preview: String::new(),
        }])),
        "la imagen debe ser PNG, JPEG, GIF o WebP",
        "un tipo que los proveedores no hablan debe rechazarse"
    );

    let previa = format!("data:image/png;base64,{PNG_MINIMO}");
    let con_previa = normalizar_imagenes(vec![AgentImage {
        preview: previa.clone(),
        ..imagen_png()
    }])
    .expect("la miniatura válida entra");
    assert_eq!(con_previa[0].preview, previa);
    assert_eq!(
        error_de_imagenes(normalizar_imagenes(vec![AgentImage {
            preview: "data:text/html;base64,PGI+aG9sYTwvYj4=".to_owned(),
            ..imagen_png()
        }])),
        "la vista previa de la imagen no es válida",
        "una vista previa que no es imagen debe rechazarse"
    );
    assert_eq!(
        error_de_imagenes(normalizar_imagenes(vec![imagen_png(); MAX_IMAGENES + 1])),
        "puedes adjuntar hasta 4 imágenes por mensaje",
        "más de cuatro imágenes debe rechazarse"
    );

    // Los topes de peso se miden sobre los bytes decodificados, no sobre el
    // base64: si se colara una imagen de 3 MB, el proveedor cobraría el turno
    // entero y el cuerpo HTTP podría pasar del límite.
    assert_eq!(
        error_de_imagenes(normalizar_imagenes(vec![AgentImage {
            data: relleno(MAX_IMAGEN_BYTES + 1),
            ..imagen_png()
        }])),
        "cada imagen puede pesar hasta 2 MB después de comprimirla"
    );
    let cuatro = vec![
        AgentImage {
            data: relleno(1_700_000),
            ..imagen_png()
        };
        4
    ];
    let error = error_de_imagenes(normalizar_imagenes(cuatro));
    assert!(
        error.contains("6 MB"),
        "cuatro imágenes de 1,7 MB deben pasar de 6 MB en total: {error}"
    );
}

#[test]
fn normalizar_imagenes_bordes_de_base64_y_miniatura() {
    assert_eq!(
        normalizar_imagenes(Vec::new()).expect("sin imágenes no hay nada que validar"),
        Vec::new()
    );
    for data in [String::new(), "no es base64".to_owned()] {
        assert_eq!(
            error_de_imagenes(normalizar_imagenes(vec![AgentImage {
                data,
                ..imagen_png()
            }])),
            "la imagen no llegó completa; vuelve a adjuntarla"
        );
    }
    assert_eq!(
        error_de_imagenes(normalizar_imagenes(vec![AgentImage {
            data: relleno(0),
            preview: format!("data:image/png;base64,{}", "A".repeat(MAX_PREVIEW_BYTES)),
            ..imagen_png()
        }])),
        "la vista previa de la imagen es demasiado grande"
    );
    assert_eq!(
        error_de_imagenes(normalizar_imagenes(vec![AgentImage {
            data: relleno(0),
            preview: "image/png;base64,AAAA".to_owned(),
            ..imagen_png()
        }])),
        "la vista previa de la imagen no es válida"
    );
}

fn turno_de_prueba() -> Turno {
    Turno {
        base_url: String::new(),
        modelo: "gpt-prueba".to_owned(),
        modo: "ask".to_owned(),
        cwd: String::new(),
        folders: Vec::new(),
        cerebro: false,
        mensaje: String::new(),
        imagenes: Vec::new(),
        clave: String::new(),
        proveedor: None,
        programas: Vec::new(),
        max_steps: 0,
        org_tools: Vec::new(),
        org_note: String::new(),
        window_tokens: 0,
        max_tokens: 0,
        cost_input_per_mtok: 0.0,
        cost_output_per_mtok: 0.0,
    }
}

fn agente_de_prueba() -> (Agent, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("carpeta temporal");
    let conversaciones = Conversations::with_unscoped_store(sessions::Store {
        dir: dir.path().to_path_buf(),
        prefix: "c-".to_owned(),
    });
    (
        Agent::new(
            conversaciones,
            Arc::new(ApprovalQueue::new()),
            Arc::new(Nunca),
        ),
        dir,
    )
}

/// Solo-imagen es un turno válido; sin texto ni imágenes sigue siendo inválido.
#[test]
fn preparar_acepta_solo_imagen_y_rechaza_el_vacio() {
    let imagen = Image {
        mime: "image/png".to_owned(),
        data: PNG_MINIMO.to_owned(),
        preview: format!("data:image/png;base64,{PNG_MINIMO}"),
    };
    let mut turno = turno_de_prueba();
    turno.imagenes = vec![imagen.clone()];

    let (agente, _dir) = agente_de_prueba();
    let preparado = agente
        .preparar("  ", turno)
        .expect("una imagen sin texto se puede enviar");
    assert_eq!(preparado.sesion.messages[0].content, "");
    assert_eq!(
        preparado.sesion.messages[0].images,
        Some(vec![imagen]),
        "el historial guarda la imagen normalizada"
    );
    drop(preparado);

    let (vacio, _dir) = agente_de_prueba();
    let error = vacio
        .preparar("   ", turno_de_prueba())
        .err()
        .expect("sin texto ni imágenes no entra");
    assert!(
        matches!(&error, AgentError::Invalid(texto) if texto == "escribe un mensaje o adjunta una imagen"),
        "error = {error:?}"
    );
}

#[test]
fn preparar_con_imagen_igual_rechaza_mas_de_80000_caracteres() {
    let mut turno = turno_de_prueba();
    turno.imagenes = vec![Image {
        mime: "image/png".to_owned(),
        data: PNG_MINIMO.to_owned(),
        preview: String::new(),
    }];
    let (agente, _dir) = agente_de_prueba();
    let error = agente
        .preparar(&"a".repeat(Agent::MAX_MENSAJE + 1), turno)
        .err()
        .expect("el tope de texto sigue valiendo con imágenes");
    assert!(
        matches!(&error, AgentError::Invalid(texto) if texto == "el mensaje no puede tener más de 80000 caracteres"),
        "error = {error:?}"
    );
}

#[test]
fn los_pasos_en_vivo_se_recortan_como_al_reconstruir() {
    let (agente, _dir) = agente_de_prueba();
    let uso = Arc::new(Mutex::new((0i64, 0i64)));
    let emitir = agente.emisor(agente.generation(), Arc::clone(&uso));

    emitir(Event::ToolResult {
        tool: "leer".to_owned(),
        text: "x".repeat(5000),
    });

    let pasos = agente.steps();
    assert_eq!(pasos.len(), 1);
    assert!(
        pasos[0].text.chars().count() <= 2001,
        "el paso en vivo viaja completo en cada sondeo: {}",
        pasos[0].text.len()
    );
    assert!(pasos[0].text.ends_with('…'));
}
