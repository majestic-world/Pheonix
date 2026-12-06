# 03: Revisar diferenças e registrar somente o índice ativo

Status: ready-for-agent

Fonte: [spec](../spec.md), histórias 21–27.

Bloqueado por: 02.

## Aceite pela janela

Comparar patches e commit com Git externo, incluindo preparação parcial, arquivos novos, removidos, binários, renomeados, atualização externa e rejeição de hook.

Evidências e commits: [registro de execução](../execution.md).

## Answer

Execução: resolved. A revisão, o índice, o commit e os erros concordaram com o Git independente nas worktrees descartáveis.

## Comments

`2dbbe99` — O Git externo confirmou `indexed` no commit e `working only` no arquivo. O hook de teste recusou o commit sem mudar HEAD. As duas comparações, a visão lado a lado, a retirada sem HEAD preservando edição posterior, o stage de renomeação já preparada e editada de novo, a exclusão e o arquivo binário foram exercitados pela janela. A leitura passou a atualizar após alterações externas sem clicar em Refresh.
