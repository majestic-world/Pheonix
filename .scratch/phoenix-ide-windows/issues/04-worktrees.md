# 04: Trabalhar em duas worktrees sem cruzar alterações

Status: ready-for-agent

Fonte: [spec](../spec.md), histórias 29–33.

Bloqueado por: 03.

## Aceite pela janela

Listar worktrees externas; criar por base ou branch disponível, conferir isolamento por commit e recusar remoção principal, bloqueada, suja ou em uso.

Evidências e commits: [registro de execução](../execution.md).

## Comments

`32f881b` — Uma worktree criada pelo painel e uma criada externamente preservaram índices, arquivos e HEAD independentes após commit em somente uma delas. Codex e Claude Code abriram em caminhos distintos; o consentimento do Codex foi solicitado ao usuário, e a confirmação independente do Claude permaneceu sem resposta. Verificados branch ocupada, branch existente disponível, colisão de destino, worktree bloqueada, sessão ativa, edição, índice, arquivo não rastreado e cancelamento. Remoção confirmada preservou a branch. Correção integrada testada com confirmações nativas consecutivas.
