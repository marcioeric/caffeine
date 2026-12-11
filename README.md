# Caffeine

Cliente HTTP desktop nativo, escrito em Rust, no estilo do Insomnia: local-first, com sincronização entre dispositivos por um servidor próprio.

> Status: M3 concluído. Além do M2 (pastas, ambientes, segredos no cofre, histórico), importa coleções do Insomnia (v4 e v5) e do Postman (v2.0/v2.1), e transforma um cURL colado na barra de URL em request.
> Protocolos: HTTP, GraphQL, SSE (eventos ao vivo), WebSocket e gRPC (unary e server streaming, schema por `.proto` ou reflection).

## Estrutura

| Caminho | O que é |
| --- | --- |
| `crates/caffeine-core` | Modelo de dados (workspaces, pastas, requests, ambientes) e resolução de `{{ variáveis }}` |
| `crates/caffeine-http` | Execução das requests HTTP, SSE e WebSocket |
| `crates/caffeine-grpc` | Chamadas gRPC dinâmicas: `.proto` (protox) ou reflection, mensagens em JSON |
| `crates/caffeine-store` | Workspace em disco: um YAML por request, pasta e ambiente; segredos em `.local/` |
| `crates/caffeine-import` | Importação de Insomnia v4/v5, Postman v2.1 e cURL (M3) |
| `crates/caffeine-protocol` | Mensagens de sincronização, compartilhadas entre app e servidor (M4) |
| `crates/caffeine-sync` | Cliente de sincronização (M4) |
| `apps/desktop` | App desktop nativo com [GPUI](https://github.com/zed-industries/zed) + [gpui-kit](https://github.com/longbridge/gpui-kit) |
| `apps/server` | `caffeine-server`: contas e sincronização (axum + Postgres) |

## Onde ficam os dados

O workspace padrão fica na pasta de dados do sistema (`~/.local/share/Caffeine/workspaces/default` no Linux, `~/Library/Application Support/Caffeine/...` no macOS, `%APPDATA%\Caffeine\...` no Windows). Para usar outra pasta: `CAFFEINE_WORKSPACE=/caminho cargo run -p caffeine-desktop`.

- Requests, pastas e ambientes: um YAML por item (é isso que vai sincronizar).
- `.local/` só desta máquina: ambiente ativo, `history.sqlite` (últimas 50 respostas de cada request).
- Variáveis secretas: no cofre do sistema (Keychain, Credential Manager ou Secret Service). Se o cofre não estiver disponível, ficam em `.local/secrets.yaml` e migram sozinhas quando ele aparecer.

## Rodando

```sh
# App desktop
cargo run -p caffeine-desktop

# Servidor (porta 8080; mude com CAFFEINE_ADDR)
cargo run -p caffeine-server
curl localhost:8080/health

# Servidor gRPC de exemplo, com reflection, em localhost:50051
cargo run -p caffeine-grpc --example servidor_demo

# Testes
cargo test --workspace
```

No Linux, o GPUI precisa de algumas bibliotecas do sistema:

```sh
sudo apt-get install libxkbcommon-x11-dev libwayland-dev libvulkan-dev \
  libfontconfig-dev libx11-xcb-dev libxcb1-dev libasound2-dev libssl-dev libzstd-dev
```

## Roadmap

M0 fundação → M1 primeira request → M2 coleções e ambientes → M3 importação → M4 sincronização (MVP) → M5 release.
