//! Conexões WebSocket: abre, envia mensagens e repassa tudo o que acontece
//! como [`WsEvent`] por um canal, para a interface mostrar ao vivo.

use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::{
    self, Message,
    client::IntoClientRequest,
    http::{HeaderName, HeaderValue},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

/// De onde veio uma mensagem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Sent,
    Received,
}

/// Algo que aconteceu na conexão, com o instante desde a abertura.
#[derive(Debug, Clone, PartialEq)]
pub enum WsEvent {
    /// Handshake concluído.
    Open {
        status: u16,
        headers: Vec<(String, String)>,
    },
    Message {
        dir: Direction,
        /// Texto da mensagem. Binárias aparecem em hexadecimal.
        text: String,
        binary: bool,
        at: Duration,
    },
    /// Conexão encerrada, por qualquer um dos lados.
    Closed {
        code: Option<u16>,
        reason: String,
        at: Duration,
    },
    Error(String),
}

/// Controle de uma conexão aberta. Soltar o controle fecha a conexão.
#[derive(Debug, Clone)]
pub struct WsHandle {
    tx: UnboundedSender<Command>,
}

#[derive(Debug)]
enum Command {
    Send(String),
    Close,
}

impl WsHandle {
    /// Envia uma mensagem de texto. Devolve `false` se a conexão já fechou.
    pub fn send(&self, text: impl Into<String>) -> bool {
        self.tx.send(Command::Send(text.into())).is_ok()
    }

    /// Fecha a conexão com código 1000.
    pub fn close(&self) {
        let _ = self.tx.send(Command::Close);
    }
}

/// Abre a conexão e devolve o controle. Os eventos (inclusive o `Open`)
/// chegam por `events`. Precisa rodar dentro de um runtime Tokio.
pub async fn connect(
    url: &str,
    headers: &[(String, String)],
    events: UnboundedSender<WsEvent>,
) -> Result<WsHandle, String> {
    let mut request = url
        .into_client_request()
        .map_err(|e| format!("URL inválida: {e}"))?;
    for (k, v) in headers {
        let name =
            HeaderName::from_bytes(k.as_bytes()).map_err(|_| format!("header inválido: {k}"))?;
        let value =
            HeaderValue::from_str(v).map_err(|_| format!("valor inválido no header {k}"))?;
        request.headers_mut().append(name, value);
    }
    let connect = tokio_tungstenite::connect_async(request);
    let (stream, response) = tokio::time::timeout(Duration::from_secs(15), connect)
        .await
        .map_err(|_| "tempo esgotado ao conectar".to_string())?
        .map_err(describe)?;
    let started = Instant::now();
    let _ = events.send(WsEvent::Open {
        status: response.status().as_u16(),
        headers: response
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
    });

    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(pump(stream, rx, events, started));
    Ok(WsHandle { tx })
}

async fn pump<S>(
    stream: tokio_tungstenite::WebSocketStream<S>,
    mut commands: UnboundedReceiver<Command>,
    events: UnboundedSender<WsEvent>,
    started: Instant,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut source) = stream.split();
    let closed = |code: Option<u16>, reason: String| WsEvent::Closed {
        code,
        reason,
        at: started.elapsed(),
    };
    loop {
        tokio::select! {
            cmd = commands.recv() => match cmd {
                Some(Command::Send(text)) => {
                    if let Err(e) = sink.send(Message::text(text.clone())).await {
                        let _ = events.send(WsEvent::Error(describe(e)));
                        break;
                    }
                    let _ = events.send(WsEvent::Message {
                        dir: Direction::Sent,
                        text,
                        binary: false,
                        at: started.elapsed(),
                    });
                }
                // Close pedido ou controle solto.
                _ => {
                    let frame = CloseFrame { code: CloseCode::Normal, reason: "".into() };
                    let _ = sink.send(Message::Close(Some(frame))).await;
                    // Espera o eco do close, sem travar para sempre.
                    let wait = async {
                        while let Some(Ok(msg)) = source.next().await {
                            if let Message::Close(_) = msg { break; }
                        }
                    };
                    let _ = tokio::time::timeout(Duration::from_secs(2), wait).await;
                    let _ = events.send(closed(Some(1000), "fechada pelo Caffeine".into()));
                    break;
                }
            },
            msg = source.next() => match msg {
                Some(Ok(Message::Text(text))) => {
                    let _ = events.send(WsEvent::Message {
                        dir: Direction::Received,
                        text: text.to_string(),
                        binary: false,
                        at: started.elapsed(),
                    });
                }
                Some(Ok(Message::Binary(bytes))) => {
                    let _ = events.send(WsEvent::Message {
                        dir: Direction::Received,
                        text: hex(&bytes),
                        binary: true,
                        at: started.elapsed(),
                    });
                }
                Some(Ok(Message::Close(frame))) => {
                    let (code, reason) = match frame {
                        Some(f) => (Some(u16::from(f.code)), f.reason.to_string()),
                        None => (None, String::new()),
                    };
                    let _ = events.send(closed(code, reason));
                    break;
                }
                // Ping e pong são respondidos pela própria tungstenite.
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    let _ = events.send(WsEvent::Error(describe(e)));
                    let _ = events.send(closed(None, "conexão perdida".into()));
                    break;
                }
                None => {
                    let _ = events.send(closed(None, "conexão encerrada".into()));
                    break;
                }
            },
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn describe(e: tungstenite::Error) -> String {
    use tungstenite::Error as E;
    match e {
        E::Http(res) => format!("o servidor recusou o WebSocket ({})", res.status()),
        E::Io(e) => format!("falha de conexão: {e}"),
        E::Url(e) => format!("URL inválida: {e}"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        extract::ws::{Message as AxMessage, WebSocketUpgrade},
        routing::get,
    };

    async fn echo_server() -> String {
        let app = Router::new().route(
            "/ws",
            get(|ws: WebSocketUpgrade| async {
                ws.on_upgrade(|mut socket| async move {
                    let _ = socket.send(AxMessage::Text("bem-vindo".into())).await;
                    while let Some(Ok(msg)) = socket.recv().await {
                        match msg {
                            AxMessage::Text(t) => {
                                let _ = socket
                                    .send(AxMessage::Text(format!("eco: {t}").into()))
                                    .await;
                            }
                            AxMessage::Close(_) => break,
                            _ => {}
                        }
                    }
                })
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("ws://{addr}/ws")
    }

    async fn next(rx: &mut UnboundedReceiver<WsEvent>) -> WsEvent {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("evento demorou")
            .expect("canal fechado")
    }

    fn text_of(e: &WsEvent) -> (Direction, String) {
        match e {
            WsEvent::Message { dir, text, .. } => (*dir, text.clone()),
            other => panic!("esperava mensagem, veio {other:?}"),
        }
    }

    #[tokio::test]
    async fn conversa_e_fecha() {
        let url = echo_server().await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let ws = connect(&url, &[("x-teste".into(), "1".into())], tx)
            .await
            .unwrap();

        assert!(matches!(
            next(&mut rx).await,
            WsEvent::Open { status: 101, .. }
        ));
        assert_eq!(
            text_of(&next(&mut rx).await),
            (Direction::Received, "bem-vindo".into())
        );

        assert!(ws.send("oi"));
        assert_eq!(
            text_of(&next(&mut rx).await),
            (Direction::Sent, "oi".into())
        );
        assert_eq!(
            text_of(&next(&mut rx).await),
            (Direction::Received, "eco: oi".into())
        );

        ws.close();
        assert!(matches!(
            next(&mut rx).await,
            WsEvent::Closed {
                code: Some(1000),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn recusa_vira_erro_legivel() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = connect("ws://127.0.0.1:1/nada", &[], tx).await.unwrap_err();
        assert!(err.starts_with("falha de conexão"), "{err}");
    }
}
