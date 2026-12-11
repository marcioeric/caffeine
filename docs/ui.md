# Regras de interface do Caffeine

## Modais

- **Toda modal deixa o fundo desfocado (blur).** O GPUI ainda não tem desfoque de fundo
  nativo, então, por enquanto, o fundo recebe um véu escuro forte e translúcido
  (`theme.overlay` em `apps/desktop/src/theme.rs`). Quando o blur real existir, ele
  entra no mesmo lugar e vale para todas as modais.
- Modais usam `WindowExt::open_dialog`, com título claro e ação principal na cor da marca
  (por exemplo, "Concluído" ou "Salvar"). Enter confirma quando houver um campo de texto.

## Identidade visual

- Layout em três colunas, inspirado nas primeiras versões do Insomnia, com cores próprias
  do Caffeine (marca `#c8915a`, tema escuro).
- Telas novas pedem acabamento: espaçamento consistente, rótulos de seção em caixa alta
  discreta e nada de caixas soltas lado a lado quando o elemento é um só (ex.: barra de URL).
