//! Chamadas de verdade contra o servidor de exemplo.

#[path = "../examples/servidor_demo.rs"]
mod demo;

use std::time::Duration;

use caffeine_grpc::{GrpcError, Schema, call};
use tokio::sync::mpsc;

async fn servidor() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(demo::serve(listener, Duration::from_millis(5)));
    addr.to_string()
}

fn json(s: &str) -> serde_json::Value {
    serde_json::from_str(s).unwrap()
}

#[tokio::test]
async fn reflection_unary_e_streaming() {
    let addr = servidor().await;
    let schema = Schema::from_reflection(&addr, &[]).await.unwrap();
    let names: Vec<_> = schema.methods().into_iter().map(|m| m.full_name).collect();
    assert_eq!(
        names,
        ["cafe.v1.Cafeteria/Acompanhar", "cafe.v1.Cafeteria/Pedir"]
    );

    // Unary, com metadata.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = call(
        &addr,
        &schema,
        "cafe.v1.Cafeteria/Pedir",
        r#"{ "bebida": "cappuccino", "quantidade": 2 }"#,
        &[("X-Cliente".into(), "Márcio".into())],
        tx,
    )
    .await;
    // Valor não-ASCII em metadata é recusado com erro claro.
    assert!(matches!(out, Err(GrpcError::BadMetadata(_))));

    let (tx, mut rx2) = mpsc::unbounded_channel();
    let out = call(
        &addr,
        &schema,
        "cafe.v1.Cafeteria/Pedir",
        r#"{ "bebida": "cappuccino", "quantidade": 2 }"#,
        &[("X-Cliente".into(), "Marcio".into())],
        tx,
    )
    .await
    .unwrap();
    assert!(out.ok(), "{out:?}");
    assert_eq!(out.messages, 1);
    assert!(
        out.headers
            .iter()
            .any(|(k, v)| k == "x-cafeteria" && v == "demo")
    );
    let reply = json(&rx2.recv().await.unwrap().json);
    assert_eq!(reply["mensagem"], "2x cappuccino saindo para Marcio!");
    assert_eq!(reply["total"], 13.0);
    assert!(rx.try_recv().is_err());

    // Server streaming: as cinco etapas, na ordem.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = call(
        &addr,
        &schema,
        "cafe.v1.Cafeteria/Acompanhar",
        "{}",
        &[],
        tx,
    )
    .await
    .unwrap();
    assert!(out.ok());
    assert_eq!(out.messages, 5);
    let mut progresso = vec![];
    while let Ok(m) = rx.try_recv() {
        progresso.push(json(&m.json)["progresso"].as_i64().unwrap_or(0));
    }
    assert_eq!(progresso, [0, 25, 60, 85, 100]);
}

#[tokio::test]
async fn erros() {
    let addr = servidor().await;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("proto/cafeteria.proto");
    let schema = Schema::from_proto_file(&path).unwrap();

    // Status de erro do servidor volta no resultado, não como Err.
    let (tx, _rx) = mpsc::unbounded_channel();
    let out = call(&addr, &schema, "cafe.v1.Cafeteria/Pedir", "{}", &[], tx)
        .await
        .unwrap();
    assert_eq!(out.code_name, "INVALID_ARGUMENT");
    assert_eq!(out.message, "informe a bebida");

    // JSON que não bate com o tipo.
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = call(
        &addr,
        &schema,
        "cafe.v1.Cafeteria/Pedir",
        r#"{"sabor": 1}"#,
        &[],
        tx,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, GrpcError::BadMessage { .. }), "{err}");

    // Servidor fora do ar.
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = call(
        "127.0.0.1:1",
        &schema,
        "cafe.v1.Cafeteria/Pedir",
        "{}",
        &[],
        tx,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().starts_with("falha de conexão"), "{err}");
}
