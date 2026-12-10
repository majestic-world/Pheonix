# 02: Limites do Codex no rodapé e no painel

Status: ready-for-agent

Fonte: [spec](../spec.md), decisões "Fonte Codex" e "Interface"; histórias 2, 5–10, 13, 16–18, 21–23, 41, 42, 44, 47, 48.

Bloqueado por: 01.

O que entregar: consulta avulsa ao `codex app-server` (`account/read` e `account/rateLimits/read`), rodapé **Limites** e painel **Limites de uso** exibindo o Codex de ponta a ponta.

## Critérios de aceite

- [ ] Janelas classificadas pela duração; plano só semanal não vira 5 horas.
- [ ] Sem login, conta que não é do ChatGPT, CLI ausente e prazo esgotado viram estados próprios.
- [ ] Rodapé com chip e cores a partir de 80% e 95%; painel com barras, renovação, estado e Atualizar.

## Evidências de implementação
