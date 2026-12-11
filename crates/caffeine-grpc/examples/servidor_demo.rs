//! Servidor gRPC de exemplo, com reflection, para testar o Caffeine:
//!
//! ```sh
//! cargo run -p caffeine-grpc --example servidor_demo
//! ```
//!
//! Atende `cafe.v1.Cafeteria` (proto/cafeteria.proto) em `localhost:50051`.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use caffeine_grpc::DynCodec;
use futures_util::Stream;
use prost::Message as _;
use prost_reflect::{DescriptorPool, DynamicMessage, MessageDescriptor, Value};
use tonic::server::{NamedService, ServerStreamingService, UnaryService};
use tonic::{Request, Response, Status};

type BoxFuture<T> = Pin<Box<dyn std::future::Future<Output = T> + Send>>;
type EtapaStream = Pin<Box<dyn Stream<Item = Result<DynamicMessage, Status>> + Send>>;

#[derive(Clone)]
pub struct Cafeteria {
    pool: DescriptorPool,
    /// Pausa entre as etapas do streaming.
    delay: Duration,
    pedidos: Arc<AtomicU32>,
}

impl NamedService for Cafeteria {
    const NAME: &'static str = "cafe.v1.Cafeteria";
}

impl Cafeteria {
    fn msg(&self, name: &str) -> MessageDescriptor {
        self.pool.get_message_by_name(name).expect("tipo do proto")
    }
}

fn text(m: &DynamicMessage, field: &str) -> String {
    m.get_field_by_name(field)
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn int(m: &DynamicMessage, field: &str) -> i32 {
    m.get_field_by_name(field)
        .and_then(|v| v.as_i32())
        .unwrap_or(0)
}

struct Pedir(Cafeteria);

impl UnaryService<DynamicMessage> for Pedir {
    type Response = DynamicMessage;
    type Future = BoxFuture<Result<Response<DynamicMessage>, Status>>;

    fn call(&mut self, req: Request<DynamicMessage>) -> Self::Future {
        let svc = self.0.clone();
        Box::pin(async move {
            let cliente = req
                .metadata()
                .get("x-cliente")
                .and_then(|v| v.to_str().ok())
                .map(|c| format!(" para {c}"))
                .unwrap_or_default();
            let pedido = req.into_inner();
            let bebida = text(&pedido, "bebida");
            if bebida.trim().is_empty() {
                return Err(Status::invalid_argument("informe a bebida"));
            }
            let qtd = int(&pedido, "quantidade").max(1);
            let n = svc.pedidos.fetch_add(1, Ordering::Relaxed) + 1;
            let mut reply = DynamicMessage::new(svc.msg("cafe.v1.PedidoReply"));
            reply.set_field_by_name("id", Value::String(format!("PED-{n:04}")));
            reply.set_field_by_name(
                "mensagem",
                Value::String(format!("{qtd}x {bebida} saindo{cliente}!")),
            );
            reply.set_field_by_name("total", Value::F64(qtd as f64 * 6.5));
            let mut res = Response::new(reply);
            res.metadata_mut()
                .insert("x-cafeteria", "demo".parse().unwrap());
            Ok(res)
        })
    }
}

struct Acompanhar(Cafeteria);

impl ServerStreamingService<DynamicMessage> for Acompanhar {
    type Response = DynamicMessage;
    type ResponseStream = EtapaStream;
    type Future = BoxFuture<Result<Response<EtapaStream>, Status>>;

    fn call(&mut self, _req: Request<DynamicMessage>) -> Self::Future {
        let svc = self.0.clone();
        Box::pin(async move {
            let etapas = [
                ("pedido recebido", 0),
                ("moendo os grãos", 25),
                ("extraindo", 60),
                ("vaporizando o leite", 85),
                ("pronto", 100),
            ];
            let desc = svc.msg("cafe.v1.Etapa");
            let delay = svc.delay;
            let stream = futures_util::stream::unfold(0usize, move |i| {
                let desc = desc.clone();
                async move {
                    let (status, progresso) = *etapas.get(i)?;
                    if i > 0 {
                        tokio::time::sleep(delay).await;
                    }
                    let mut m = DynamicMessage::new(desc);
                    m.set_field_by_name("status", Value::String(status.into()));
                    m.set_field_by_name("progresso", Value::I32(progresso));
                    Some((Ok(m), i + 1))
                }
            });
            Ok(Response::new(Box::pin(stream) as EtapaStream))
        })
    }
}

impl<B> tower_service::Service<http::Request<B>> for Cafeteria
where
    B: tonic::codegen::Body + Send + 'static,
    B::Error: Into<tonic::codegen::StdError> + Send + 'static,
{
    type Response = http::Response<tonic::body::Body>;
    type Error = Infallible;
    type Future = BoxFuture<Result<Self::Response, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: http::Request<B>) -> Self::Future {
        let svc = self.clone();
        let codec = DynCodec(svc.msg("cafe.v1.PedidoRequest"));
        match req.uri().path() {
            "/cafe.v1.Cafeteria/Pedir" => {
                Box::pin(
                    async move { Ok(tonic::server::Grpc::new(codec).unary(Pedir(svc), req).await) },
                )
            }
            "/cafe.v1.Cafeteria/Acompanhar" => Box::pin(async move {
                Ok(tonic::server::Grpc::new(codec)
                    .server_streaming(Acompanhar(svc), req)
                    .await)
            }),
            _ => Box::pin(
                async move { Ok(Status::unimplemented("método desconhecido").into_http()) },
            ),
        }
    }
}

/// Sobe o servidor (com reflection v1) no listener dado.
pub async fn serve(listener: tokio::net::TcpListener, delay: Duration) {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/proto/cafeteria.proto");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/proto");
    let fds = protox::compile([path], [dir]).expect("proto de exemplo");
    let bytes: &'static [u8] = Box::leak(fds.encode_to_vec().into_boxed_slice());
    let pool = DescriptorPool::decode(bytes).expect("descritores");
    let reflection = tonic_reflection::server::Builder::configure()
        .register_encoded_file_descriptor_set(bytes)
        .build_v1()
        .expect("reflection");
    let svc = Cafeteria {
        pool,
        delay,
        pedidos: Arc::new(AtomicU32::new(0)),
    };
    tonic::transport::Server::builder()
        .add_service(svc)
        .add_service(reflection)
        .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
        .await
        .expect("servidor gRPC");
}

#[allow(dead_code)]
#[tokio::main]
async fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:50051".into());
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("porta");
    println!("cafe.v1.Cafeteria ouvindo em {addr} (com reflection)");
    serve(listener, Duration::from_millis(700)).await;
}
