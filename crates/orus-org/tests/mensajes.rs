//! Contrato de los mensajes: argumentos, paginación y nulos del servidor.

mod comun;

use orus_org::mensajes;
use serde_json::json;

use comun::{Fake, assert_llamadas};

#[tokio::test]
async fn mensajes_arman_los_argumentos_del_contrato() {
    let fake = Fake::texto(&[
        r#"{"user_id": "u1", "organization": {"slug": "acme"}}"#,
        r#"{"tasks": [{"id": "t1"}], "has_more": true, "next_offset": 50}"#,
        r#"{"tasks": [{"id": "t2"}]}"#,
        r#"{"rooms": [{"room_id": "r1"}]}"#,
        "ok",
        "ok",
        "ok",
        "ok",
        "ok",
        "ok",
    ]);

    let me = mensajes::me(&fake).await.unwrap();
    assert_eq!(
        (me.user_id.as_str(), me.organization.slug.as_str()),
        ("u1", "acme")
    );

    let page = mensajes::tasks_page(&fake, 50).await.unwrap();
    assert!(page.has_more);
    assert_eq!(page.next_offset, 50);
    let todas = mensajes::tasks(&fake).await.unwrap();
    assert_eq!(todas.items.first().map(|task| task.id.as_str()), Some("t2"));

    let rooms = mensajes::rooms(&fake).await.unwrap();
    assert_eq!(rooms.items[0].room_id, "r1");

    mensajes::send(&fake, "r1", "hola", "").await.unwrap();
    mensajes::send(&fake, "r1", "hola", "m9").await.unwrap();
    mensajes::mark_room_read(&fake, "r1").await.unwrap();
    mensajes::mark_mentions_read(&fake, &[]).await.unwrap();
    mensajes::mark_mentions_read(&fake, &["m1".to_owned(), "m2".to_owned()])
        .await
        .unwrap();
    mensajes::send_direct(&fake, "u2", "hola", "")
        .await
        .unwrap();
    mensajes::send_direct(&fake, "u2", "hola", "m9")
        .await
        .unwrap();

    assert_llamadas(
        &fake.calls(),
        &[
            ("get_me", json!({})),
            ("get_my_tasks", json!({"offset": 50})),
            ("get_my_tasks", json!({})),
            ("list_my_chat_rooms", json!({"limit": 50})),
            (
                "send_chat_message",
                json!({"room_id": "r1", "body": "hola"}),
            ),
            (
                "send_chat_message",
                json!({"room_id": "r1", "body": "hola", "reply_to_id": "m9"}),
            ),
            ("mark_chat_read", json!({"room_id": "r1"})),
            ("mark_chat_read", json!({"message_ids": ["m1", "m2"]})),
            (
                "send_chat_message",
                json!({"to_user_id": "u2", "body": "hola"}),
            ),
            (
                "send_chat_message",
                json!({"to_user_id": "u2", "body": "hola", "reply_to_id": "m9"}),
            ),
        ],
    );
}

#[tokio::test]
async fn messages_pagina_en_orden_de_lectura_y_limita_el_largo() {
    // El servidor manda la más nueva primero; cada página está invertida y la
    // última no trae next_offset.
    let fake = Fake::texto(&[
        r#"{"messages": [{"id": "m5", "created_at": "2026-11-05T12:04:00Z"}, {"id": "m4", "created_at": "2026-11-05T12:03:00Z"}], "has_more": true, "next_offset": 2}"#,
        r#"{"messages": [{"id": "m3", "created_at": "2026-11-05T12:02:00Z"}, {"id": "m2", "created_at": "2026-11-05T12:01:00Z"}], "has_more": true, "next_offset": 4}"#,
        r#"{"messages": [{"id": "m1", "created_at": "2026-11-05T12:00:00Z"}], "has_more": false}"#,
        r#"{"messages": [], "has_more": false}"#,
        r#"{"messages": [], "has_more": false}"#,
    ]);

    let primera = mensajes::messages(&fake, "r1", 2, 0).await.unwrap();
    assert_eq!(
        primera
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        ["m4", "m5"],
        "primera página en orden de lectura"
    );
    assert!(primera.has_more);
    assert_eq!(primera.next_offset, 2);

    let segunda = mensajes::messages(&fake, "r1", 2, primera.next_offset)
        .await
        .unwrap();
    assert_eq!(
        segunda
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        ["m2", "m3"]
    );
    assert!(segunda.has_more);
    assert_eq!(segunda.next_offset, 4);

    let ultima = mensajes::messages(&fake, "r1", 2, segunda.next_offset)
        .await
        .unwrap();
    assert_eq!(
        ultima
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        ["m1"]
    );
    assert!(!ultima.has_more);
    assert_eq!(ultima.next_offset, 0, "sin next_offset queda en cero");

    // Un límite fuera de rango no se manda tal cual: cae al fijo de 50.
    mensajes::messages(&fake, "r1", 0, 0).await.unwrap();
    mensajes::messages(&fake, "r1", 51, 0).await.unwrap();

    let calls = fake.calls();
    assert_eq!(calls.len(), 5);
    assert_eq!(
        calls
            .iter()
            .map(|(_, args)| args.get("limit").and_then(|limit| limit.as_i64()))
            .collect::<Vec<_>>(),
        [Some(2), Some(2), Some(2), Some(50), Some(50)]
    );
}

#[tokio::test]
async fn nulos_y_paginacion_del_servidor_se_conservan() {
    let fake = Fake::texto(&[
        r#"{
            "messages": [{
                "id": "m1",
                "created_at": "2026-11-05T12:00:00Z",
                "reactions": [{"emoji": "👍", "count": null, "mine": false}],
                "attachments": [{"id": "a1", "file_name": "f.pdf", "size_bytes": null, "download_url": "u"}]
            }],
            "has_more": true,
            "next_offset": null
        }"#,
        r#"{
            "tasks": [{"id": "t1"}],
            "count": 1, "total": 30, "has_more": true, "truncated": true, "next_offset": 30
        }"#,
        r#"{"rooms": [], "count": null, "total": null, "next_offset": null}"#,
    ]);

    let pagina = mensajes::messages(&fake, "r1", 50, 0).await.unwrap();
    assert_eq!(pagina.next_offset, 0, "next_offset null es cero");
    let mensaje = &pagina.messages[0];
    assert_eq!(mensaje.reactions.as_ref().unwrap()[0].count, 0);
    assert_eq!(mensaje.attachments.as_ref().unwrap()[0].size_bytes, 0);

    // La forma de la página que devuelve el servidor no se descarta.
    let tareas = mensajes::tasks(&fake).await.unwrap();
    let valor = serde_json::to_value(&tareas).unwrap();
    assert_eq!(valor["has_more"], json!(true), "faltan tareas asignadas");
    assert_eq!(valor["truncated"], json!(true));
    assert_eq!(valor["next_offset"], json!(30));

    let salas = mensajes::rooms(&fake).await.unwrap();
    assert_eq!(
        (salas.count, salas.total, salas.has_more, salas.next_offset),
        (0, 0, false, 0)
    );
}
