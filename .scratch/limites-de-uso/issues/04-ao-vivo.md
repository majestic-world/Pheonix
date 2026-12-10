# 04: Atualização ao vivo pelos chats

Status: ready-for-agent

Fonte: [spec](../spec.md), decisões "Fonte Codex" (atualização ao vivo) e "Fonte Claude" (complemento); histórias 27, 28.

Bloqueado por: 01, 02, 03.

O que entregar: `account/rateLimits/updated` do Codex e `rate_limit_event` do Claude viram um evento de limites que o chat encaminha ao armazenamento.

## Critérios de aceite

- [ ] Atualizações parciais mescladas, sem apagar janelas ausentes.
- [ ] Vários chats resultam em um único valor por provedor.

## Evidências de implementação
