# 04: Atualização ao vivo pelos chats

Status: done

Fonte: [spec](../spec.md), decisões "Fonte Codex" (atualização ao vivo) e "Fonte Claude" (complemento); histórias 27, 28.

Bloqueado por: 01, 02, 03.

O que entregar: `account/rateLimits/updated` do Codex e `rate_limit_event` do Claude viram um evento de limites que o chat encaminha ao armazenamento.

## Critérios de aceite

- [x] Atualizações parciais mescladas, sem apagar janelas ausentes.
- [x] Vários chats resultam em um único valor por provedor.

## Evidências de implementação
- `1c159c1`. Seam B: `rolling_rate_limit_updates_reach_the_chat_as_partial_limits` (Codex) e `rate_limit_events_report_every_named_window_as_a_percentage` (Claude).
