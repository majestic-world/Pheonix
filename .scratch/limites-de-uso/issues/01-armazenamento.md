# 01: Modelo de limites, agendamento e formatação

Status: done

Fonte: [spec](../spec.md), decisões "Domínio e nomenclatura" e "Armazenamento e agendamento"; histórias 4, 11, 14, 15, 24, 25, 29–31, 45, 46.

Bloqueado por: nenhum.

O que entregar: o domínio *quota* (provedores, janelas, leitura, estado) e o armazenamento que decide quando consultar cada provedor, mescla atualizações parciais e isola falhas. Funções puras de formatação em pt-BR.

## Critérios de aceite

- [x] Consulta no início com a janela ativa, a cada 15 min, ao voltar o foco após 5 min; nada com a janela inativa.
- [x] Atualizar manual respeita 5 min (Claude) e 1 min (Codex); a próxima tentativa pedida pelo provedor vence.
- [x] Mesclagem parcial preserva janelas ausentes e adia a consulta agendada do Codex.
- [x] Falha de um provedor não afeta o outro; janela mais apertada e ordenação corretas.
- [x] Tempo relativo, percentual e "atualizado há" em pt-BR com singular e plural.

## Evidências de implementação
- `99a28a5`, ajustes em `7c32da9`. Seam A em `src/quota/tests.rs`: agendamento inicial e periódico, retorno de foco, intervalo manual, pausa do provedor, mesclagem parcial (inclusive renovação omitida), isolamento, ordem, desligamento, resposta órfã e pausa mantida ao religar; textos pt-BR.
