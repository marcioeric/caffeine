//! Chamadas gRPC sem código gerado: o schema vem de um arquivo `.proto`
//! (compilado com `protox`) ou da reflection do servidor, e as mensagens
//! entram e saem como JSON.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use prost::Message as _;
use prost_reflect::{
    DescriptorPool, DynamicMessage, MessageDescriptor, MethodDescriptor, SerializeOptions,
};
use thiserror::Error;
use tokio::sync::mpsc::UnboundedSender;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::metadata::{KeyAndValueRef, MetadataKey, MetadataMap, MetadataValue};
use tonic::transport::{Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Status};

#[derive(Debug, Error)]
pub enum GrpcError {
    #[error("não consegui ler o .proto: {0}")]
    Proto(String),
    #[error("endereço inválido: {0}")]
    Endpoint(String),
    #[error("falha de conexão: {0}")]
    Connect(String),
    #[error("o servidor não tem reflection ({0}). Escolha um arquivo .proto.")]
    NoReflection(String),
    #[error("reflection devolveu um schema inválido: {0}")]
    BadSchema(String),
    #[error("método não encontrado no schema: {0}")]
    UnknownMethod(String),
    #[error("{0} ainda não é suportado")]
    Unsupported(&'static str),
    #[error("mensagem inválida para {ty}: {msg}")]
    BadMessage { ty: String, msg: String },
    #[error("metadata inválida: {0}")]
    BadMetadata(String),
}

/// Um método de um serviço, como aparece na lista de escolha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodInfo {
    /// `pacote.Servico/Metodo`.
    pub full_name: String,
    pub client_streaming: bool,
    pub server_streaming: bool,
}

impl MethodInfo {
    /// "unary", "server streaming", "client streaming" ou "bidi".
    pub fn kind(&self) -> &'static str {
        match (self.client_streaming, self.server_streaming) {
            (false, false) => "unary",
            (false, true) => "server streaming",
            (true, false) => "client streaming",
            (true, true) => "bidi",
        }
    }
}

/// Todos os serviços e tipos conhecidos.
#[derive(Debug, Clone)]
pub struct Schema {
    pool: DescriptorPool,
}

impl Schema {
    /// Compila um `.proto`. Os imports são procurados na pasta do arquivo;
    /// os tipos `google/protobuf/*` já vêm embutidos.
    pub fn from_proto_file(path: &Path) -> Result<Self, GrpcError> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let file = path
            .file_name()
            .ok_or_else(|| GrpcError::Proto("caminho vazio".into()))?;
        let fds = protox::compile([file], [dir]).map_err(|e| GrpcError::Proto(e.to_string()))?;
        let pool = DescriptorPool::from_file_descriptor_set(fds)
            .map_err(|e| GrpcError::Proto(e.to_string()))?;
        Ok(Self { pool })
    }

    /// Pergunta ao servidor quais serviços ele tem (reflection v1, com v1alpha
    /// de reserva para servidores mais antigos).
    pub async fn from_reflection(
        target: &str,
        metadata: &[(String, String)],
    ) -> Result<Self, GrpcError> {
        let channel = connect(target).await?;
        let files = match reflection::v1(channel.clone(), metadata).await {
            Ok(files) => files,
            Err(first) => reflection::v1alpha(channel, metadata)
                .await
                .map_err(|_| first)?,
        };
        let mut pool = DescriptorPool::new();
        pool.add_file_descriptor_protos(files)
            .map_err(|e| GrpcError::BadSchema(e.to_string()))?;
        Ok(Self { pool })
    }

    pub fn methods(&self) -> Vec<MethodInfo> {
        let mut out: Vec<MethodInfo> = self
            .pool
            .services()
            .filter(|s| !s.full_name().starts_with("grpc.reflection."))
            .flat_map(|s| s.methods().collect::<Vec<_>>())
            .map(|m| MethodInfo {
                full_name: format!("{}/{}", m.parent_service().full_name(), m.name()),
                client_streaming: m.is_client_streaming(),
                server_streaming: m.is_server_streaming(),
            })
            .collect();
        out.sort_by(|a, b| a.full_name.cmp(&b.full_name));
        out
    }

    fn method(&self, full_name: &str) -> Result<MethodDescriptor, GrpcError> {
        let (service, method) = full_name
            .split_once('/')
            .ok_or_else(|| GrpcError::UnknownMethod(full_name.into()))?;
        self.pool
            .get_service_by_name(service)
            .and_then(|s| s.methods().find(|m| m.name() == method))
            .ok_or_else(|| GrpcError::UnknownMethod(full_name.into()))
    }

    /// JSON de exemplo para a mensagem de entrada, com todos os campos.
    pub fn template(&self, full_name: &str) -> Result<String, GrpcError> {
        let input = self.method(full_name)?.input();
        Ok(to_json(&DynamicMessage::new(input), true))
    }
}

/// Uma mensagem recebida, já em JSON, com o instante desde o início.
#[derive(Debug, Clone, PartialEq)]
pub struct GrpcMessage {
    pub json: String,
    pub at: Duration,
}

/// Como a chamada terminou.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// Código gRPC (0 = OK).
    pub code: i32,
    /// Nome do código, como `OK` ou `NOT_FOUND`.
    pub code_name: String,
    pub message: String,
    pub headers: Vec<(String, String)>,
    pub trailers: Vec<(String, String)>,
    pub messages: usize,
    pub elapsed: Duration,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

/// Faz a chamada. Cada mensagem recebida vai para `messages` assim que chega.
/// Erros do servidor (status != OK) voltam em [`Outcome`]; `Err` é só para o
/// que impediu a chamada de acontecer.
pub async fn call(
    target: &str,
    schema: &Schema,
    method: &str,
    json: &str,
    metadata: &[(String, String)],
    messages: UnboundedSender<GrpcMessage>,
) -> Result<Outcome, GrpcError> {
    let desc = schema.method(method)?;
    if desc.is_client_streaming() {
        return Err(GrpcError::Unsupported("client streaming"));
    }
    let input = desc.input();
    let mut de =
        serde_json::Deserializer::from_str(if json.trim().is_empty() { "{}" } else { json });
    let msg =
        DynamicMessage::deserialize(input.clone(), &mut de).map_err(|e| GrpcError::BadMessage {
            ty: input.full_name().into(),
            msg: e.to_string(),
        })?;

    let channel = connect(target).await?;
    let mut grpc = tonic::client::Grpc::new(channel);
    grpc.ready()
        .await
        .map_err(|e| GrpcError::Connect(e.to_string()))?;
    let path = format!("/{}/{}", desc.parent_service().full_name(), desc.name())
        .parse()
        .map_err(|_| GrpcError::UnknownMethod(method.into()))?;
    let mut request = tonic::Request::new(msg);
    apply_metadata(request.metadata_mut(), metadata)?;
    let codec = DynCodec(desc.output());
    let started = Instant::now();
    let mut outcome = Outcome {
        code: 0,
        code_name: code_name(Code::Ok).into(),
        message: String::new(),
        headers: vec![],
        trailers: vec![],
        messages: 0,
        elapsed: Duration::ZERO,
    };
    let send = |m: &DynamicMessage, outcome: &mut Outcome| {
        outcome.messages += 1;
        let _ = messages.send(GrpcMessage {
            json: to_json(m, false),
            at: started.elapsed(),
        });
    };

    if desc.is_server_streaming() {
        match grpc.server_streaming(request, path, codec).await {
            Ok(res) => {
                outcome.headers = pairs(res.metadata());
                let mut stream = res.into_inner();
                loop {
                    match stream.message().await {
                        Ok(Some(m)) => send(&m, &mut outcome),
                        Ok(None) => {
                            if let Ok(Some(t)) = stream.trailers().await {
                                outcome.trailers = pairs(&t);
                            }
                            break;
                        }
                        Err(status) => {
                            fill_status(&mut outcome, &status);
                            break;
                        }
                    }
                }
            }
            Err(status) => fill_status(&mut outcome, &status),
        }
    } else {
        match grpc.unary(request, path, codec).await {
            Ok(res) => {
                outcome.headers = pairs(res.metadata());
                send(res.get_ref(), &mut outcome);
            }
            Err(status) => fill_status(&mut outcome, &status),
        }
    }
    outcome.elapsed = started.elapsed();
    Ok(outcome)
}

fn fill_status(outcome: &mut Outcome, status: &Status) {
    outcome.code = status.code() as i32;
    outcome.code_name = code_name(status.code()).into();
    outcome.message = status.message().to_string();
    let md = pairs(status.metadata());
    if outcome.headers.is_empty() {
        outcome.headers = md;
    } else {
        outcome.trailers = md;
    }
}

/// `localhost:50051`, `grpc://…` e `http://…` sem TLS; `grpcs://…` e `https://…` com TLS.
fn endpoint(target: &str) -> Result<Endpoint, GrpcError> {
    let t = target.trim();
    let (scheme, rest) = match t.split_once("://") {
        Some(("grpcs" | "https", rest)) => ("https", rest),
        Some(("grpc" | "http", rest)) => ("http", rest),
        Some((other, _)) => {
            return Err(GrpcError::Endpoint(format!(
                "esquema {other}:// não serve para gRPC"
            )));
        }
        None => ("http", t),
    };
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() {
        return Err(GrpcError::Endpoint(
            "falta o endereço (ex.: localhost:50051)".into(),
        ));
    }
    let mut ep = Endpoint::from_shared(format!("{scheme}://{authority}"))
        .map_err(|e| GrpcError::Endpoint(e.to_string()))?
        .connect_timeout(Duration::from_secs(10));
    if scheme == "https" {
        ep = ep
            .tls_config(ClientTlsConfig::new().with_webpki_roots())
            .map_err(|e| GrpcError::Endpoint(e.to_string()))?;
    }
    Ok(ep)
}

async fn connect(target: &str) -> Result<Channel, GrpcError> {
    endpoint(target)?
        .connect()
        .await
        .map_err(|e| GrpcError::Connect(source_chain(&e)))
}

/// Junta a cadeia de erros sem repetir partes ("tcp connect error: tcp connect error").
fn source_chain(e: &dyn std::error::Error) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cur: Option<&dyn std::error::Error> = Some(e);
    while let Some(err) = cur {
        for piece in err.to_string().split(": ") {
            let piece = piece.trim();
            if !piece.is_empty() && piece != "transport error" && !parts.iter().any(|p| p == piece)
            {
                parts.push(piece.to_string());
            }
        }
        cur = err.source();
    }
    let text = parts.join(": ");
    if text.contains("Connection refused")
        || text.contains("os error 111")
        || text.contains("os error 10061")
    {
        return "conexão recusada (o servidor está no ar?)".into();
    }
    text
}

fn apply_metadata(map: &mut MetadataMap, metadata: &[(String, String)]) -> Result<(), GrpcError> {
    for (k, v) in metadata {
        let key = MetadataKey::from_bytes(k.to_ascii_lowercase().as_bytes())
            .map_err(|_| GrpcError::BadMetadata(k.clone()))?;
        let value: MetadataValue<_> = v
            .parse()
            .map_err(|_| GrpcError::BadMetadata(format!("valor de {k}")))?;
        map.append(key, value);
    }
    Ok(())
}

fn pairs(map: &MetadataMap) -> Vec<(String, String)> {
    map.iter()
        .map(|kv| match kv {
            KeyAndValueRef::Ascii(k, v) => (
                k.to_string(),
                v.to_str().map(str::to_string).unwrap_or_default(),
            ),
            KeyAndValueRef::Binary(k, v) => (k.to_string(), format!("{v:?}")),
        })
        .collect()
}

fn to_json(m: &DynamicMessage, with_defaults: bool) -> String {
    let opts = SerializeOptions::new()
        .skip_default_fields(!with_defaults)
        .stringify_64_bit_integers(false);
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::pretty(&mut out);
    match m.serialize_with_options(&mut ser, &opts) {
        Ok(()) => String::from_utf8(out).unwrap_or_default(),
        Err(e) => format!("(não deu para converter em JSON: {e})"),
    }
}

pub fn code_name(code: Code) -> &'static str {
    match code {
        Code::Ok => "OK",
        Code::Cancelled => "CANCELLED",
        Code::Unknown => "UNKNOWN",
        Code::InvalidArgument => "INVALID_ARGUMENT",
        Code::DeadlineExceeded => "DEADLINE_EXCEEDED",
        Code::NotFound => "NOT_FOUND",
        Code::AlreadyExists => "ALREADY_EXISTS",
        Code::PermissionDenied => "PERMISSION_DENIED",
        Code::ResourceExhausted => "RESOURCE_EXHAUSTED",
        Code::FailedPrecondition => "FAILED_PRECONDITION",
        Code::Aborted => "ABORTED",
        Code::OutOfRange => "OUT_OF_RANGE",
        Code::Unimplemented => "UNIMPLEMENTED",
        Code::Internal => "INTERNAL",
        Code::Unavailable => "UNAVAILABLE",
        Code::DataLoss => "DATA_LOSS",
        Code::Unauthenticated => "UNAUTHENTICATED",
    }
}

/// Codec de mensagens dinâmicas: codifica qualquer [`DynamicMessage`] e
/// decodifica como o tipo informado. Serve para cliente e servidor.
#[derive(Clone)]
pub struct DynCodec(pub MessageDescriptor);

pub struct DynEncoder;
pub struct DynDecoder(MessageDescriptor);

impl Codec for DynCodec {
    type Encode = DynamicMessage;
    type Decode = DynamicMessage;
    type Encoder = DynEncoder;
    type Decoder = DynDecoder;

    fn encoder(&mut self) -> Self::Encoder {
        DynEncoder
    }

    fn decoder(&mut self) -> Self::Decoder {
        DynDecoder(self.0.clone())
    }
}

impl Encoder for DynEncoder {
    type Item = DynamicMessage;
    type Error = Status;

    fn encode(&mut self, item: Self::Item, dst: &mut EncodeBuf<'_>) -> Result<(), Self::Error> {
        item.encode(dst)
            .map_err(|e| Status::internal(format!("falha ao codificar: {e}")))
    }
}

impl Decoder for DynDecoder {
    type Item = DynamicMessage;
    type Error = Status;

    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<Self::Item>, Self::Error> {
        DynamicMessage::decode(self.0.clone(), src)
            .map(Some)
            .map_err(|e| Status::internal(format!("falha ao decodificar: {e}")))
    }
}

mod reflection {
    //! Cliente de reflection: lista serviços e baixa os arquivos que os
    //! descrevem, com todas as dependências.

    use super::*;

    macro_rules! client {
        ($name:ident, $pb:path) => {
            pub async fn $name(
                channel: Channel,
                metadata: &[(String, String)],
            ) -> Result<Vec<prost_types::FileDescriptorProto>, GrpcError> {
                use pb::server_reflection_client::ServerReflectionClient;
                use pb::server_reflection_request::MessageRequest;
                use pb::server_reflection_response::MessageResponse;
                use $pb as pb;

                let mut client = ServerReflectionClient::new(channel);
                let mut ask = async |req: MessageRequest| -> Result<MessageResponse, GrpcError> {
                    let msg = pb::ServerReflectionRequest {
                        host: String::new(),
                        message_request: Some(req),
                    };
                    let mut request = tonic::Request::new(futures_util::stream::iter([msg]));
                    apply_metadata(request.metadata_mut(), metadata)?;
                    let mut stream = client
                        .server_reflection_info(request)
                        .await
                        .map_err(|s| GrpcError::NoReflection(status_text(&s)))?
                        .into_inner();
                    let res = stream
                        .message()
                        .await
                        .map_err(|s| GrpcError::NoReflection(status_text(&s)))?
                        .and_then(|r| r.message_response)
                        .ok_or_else(|| GrpcError::NoReflection("resposta vazia".into()))?;
                    match res {
                        MessageResponse::ErrorResponse(e) => {
                            Err(GrpcError::BadSchema(e.error_message))
                        }
                        other => Ok(other),
                    }
                };

                let services = match ask(MessageRequest::ListServices(String::new())).await? {
                    MessageResponse::ListServicesResponse(l) => l.service,
                    _ => return Err(GrpcError::BadSchema("resposta inesperada".into())),
                };
                let mut files: BTreeMap<String, prost_types::FileDescriptorProto> = BTreeMap::new();
                let add = |r: MessageResponse,
                           files: &mut BTreeMap<String, prost_types::FileDescriptorProto>|
                 -> Result<(), GrpcError> {
                    if let MessageResponse::FileDescriptorResponse(f) = r {
                        for bytes in f.file_descriptor_proto {
                            let fd = prost_types::FileDescriptorProto::decode(bytes.as_slice())
                                .map_err(|e| GrpcError::BadSchema(e.to_string()))?;
                            files.insert(fd.name().to_string(), fd);
                        }
                    }
                    Ok(())
                };
                for s in services {
                    if s.name.starts_with("grpc.reflection.") {
                        continue;
                    }
                    let r = ask(MessageRequest::FileContainingSymbol(s.name)).await?;
                    add(r, &mut files)?;
                }
                // Dependências que o servidor não mandou junto.
                let mut asked = HashSet::new();
                loop {
                    let missing: Vec<String> = files
                        .values()
                        .flat_map(|f| f.dependency.iter().cloned())
                        .filter(|d| !files.contains_key(d) && !asked.contains(d))
                        .collect();
                    if missing.is_empty() {
                        break;
                    }
                    for dep in missing {
                        asked.insert(dep.clone());
                        let r = ask(MessageRequest::FileByFilename(dep)).await?;
                        add(r, &mut files)?;
                    }
                }
                Ok(files.into_values().collect())
            }
        };
    }

    client!(v1, tonic_reflection::pb::v1);
    client!(v1alpha, tonic_reflection::pb::v1alpha);

    fn status_text(s: &Status) -> String {
        if s.message().is_empty() {
            code_name(s.code()).into()
        } else {
            format!("{}: {}", code_name(s.code()), s.message())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endereco() {
        let uri = |t: &str| endpoint(t).map(|e| e.uri().to_string());
        assert_eq!(uri("localhost:50051").unwrap(), "http://localhost:50051/");
        assert_eq!(uri("grpc://api:9000/x").unwrap(), "http://api:9000/");
        assert_eq!(
            uri("grpcs://api.exemplo.com").unwrap(),
            "https://api.exemplo.com/"
        );
        assert!(uri("ws://x").is_err());
        assert!(uri("").is_err());
    }

    #[test]
    fn proto_lista_metodos_e_modelo() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("proto/cafeteria.proto");
        let schema = Schema::from_proto_file(&path).unwrap();
        let methods = schema.methods();
        let names: Vec<_> = methods
            .iter()
            .map(|m| (m.full_name.as_str(), m.kind()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("cafe.v1.Cafeteria/Acompanhar", "server streaming"),
                ("cafe.v1.Cafeteria/Pedir", "unary"),
            ]
        );
        let t: serde_json::Value =
            serde_json::from_str(&schema.template("cafe.v1.Cafeteria/Pedir").unwrap()).unwrap();
        assert_eq!(t, serde_json::json!({ "bebida": "", "quantidade": 0 }));
    }

    #[test]
    fn proto_com_erro_explica() {
        let dir = std::env::temp_dir().join(format!("caffeine-grpc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ruim.proto");
        std::fs::write(&p, "syntax = \"proto3\"; message X { strin a = 1; }").unwrap();
        let err = Schema::from_proto_file(&p).unwrap_err().to_string();
        assert!(err.starts_with("não consegui ler o .proto"), "{err}");
    }
}
