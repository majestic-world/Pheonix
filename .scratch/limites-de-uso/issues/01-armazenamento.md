# 01: Modelo de limites, agendamento e formatação

Status: ready-for-agent

Fonte: [spec](../spec.md), decisões "Domínio e nomenclatura" e "Armazenamento e agendamento"; histórias 4, 11, 14, 15, 24, 25, 29–31, 45, 46.

Bloqueado por: nenhum.

O que entregar: o domínio *quota* (provedores, janelas, leitura, estado) e o armazenamento que decide quando consultar cada provedor, mescla atualizações parciais e isola falhas. Funções puras de formatação em pt-BR.

## Critérios de aceite

- [ ] Consulta no início com a janela ativa, a cada 15 min, ao voltar o foco após 5 min; nada com a janela inativa.
- [ ] Atualizar manual respeita 5 min (Claude) e 1 min (Codex); a próxima tentativa pedida pelo provedor vence.
- [ ] Mesclagem parcial preserva janelas ausentes e adia a consulta agendada do Codex.
- [ ] Falha de um provedor não afeta o outro; janela mais apertada e ordenação corretas.
- [ ] Tempo relativo, percentual e "atualizado há" em pt-BR com singular e plural.

## Evidências de implementação
