# 03: Limites do Claude

Status: done

Fonte: [spec](../spec.md), decisão "Fonte Claude"; histórias 1, 8, 9, 12, 19, 20, 25, 26, 37–40.

Bloqueado por: 01, 02.

O que entregar: leitura da credencial do Claude Code, consulta a `api.anthropic.com/api/oauth/usage` e exibição no rodapé e no painel.

## Critérios de aceite

- [x] 5 horas, semanal e semanal por modelo (Opus, Sonnet) com `utilization` em porcentagem.
- [x] Sem credencial ou token vencido viram não conectado; 401, 404, 429 (com e sem `Retry-After`) tratados.
- [x] O token só vai para o host oficial e não aparece em log, erro ou perfil.

## Evidências de implementação
- `103d886`, ajustes em `7c32da9`. Seam C em `src/quota/claude/tests.rs` (resposta, 401/404/429 com segundos e data HTTP, corpo grande, credenciais em pasta temporária, `CLAUDE_CONFIG_DIR`). Consulta real devolveu 200 com o User-Agent do Phoenix.
