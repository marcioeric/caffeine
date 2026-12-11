# Caffeine

Cliente HTTP desktop nativo, escrito em Rust, no estilo do Insomnia: local-first, com sincronização entre dispositivos por um servidor próprio.

> Status: M1. Já envia requests HTTP (método, URL, query, headers, body JSON, bearer) e mostra status, tempo, tamanho, corpo formatado e headers. Ainda sem salvar em disco (M2).

## Estrutura

| Caminho | O que é |
| --- | --- |
| `crates/caffeine-core` | Modelo de dados (workspaces, pastas, requests, ambientes) e resolução de `{{ variáveis }}` |
| `crates/caffeine-http` | Execução das requests (M1) |
| `crates/caffeine-store` | Persistência local: YAML por request + SQLite + cofre do sistema (M2) |
| `crates/caffeine-import` | Importação de Insomnia v4/v5, Postman v2.1 e cURL (M3) |
| `crates/caffeine-protocol` | Mensagens de sincronização, compartilhadas entre app e servidor (M4) |
| `crates/caffeine-sync` | Cliente de sincronização (M4) |
| `apps/desktop` | App desktop nativo com [GPUI](https://github.com/zed-industries/zed) + [gpui-kit](https://github.com/longbridge/gpui-kit) |
| `apps/server` | `caffeine-server`: contas e sincronização (axum + Postgres) |

## Rodando

```sh
# App desktop
cargo run -p caffeine-desktop

# Servidor (porta 8080; mude com CAFFEINE_ADDR)
cargo run -p caffeine-server
curl localhost:8080/health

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
