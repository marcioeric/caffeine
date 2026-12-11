# Caffeine

Cliente HTTP nativo em Rust (GPUI), estilo Insomnia, com sincronização via servidor próprio.

- Antes de mexer na interface, leia `docs/ui.md`. Regra fixa: **toda modal deixa o fundo em blur**
  (hoje, véu escuro via `theme.overlay`, porque o GPUI não tem backdrop blur).
- Textos da interface em português do Brasil.
- CI roda `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` e `cargo test --workspace`.
