# 04: Trabalhar em duas worktrees sem cruzar alterações

Status: ready-for-agent

Fonte: [spec](../spec.md), histórias 29–33.

Bloqueado por: 03.

## Aceite pela janela

Listar worktrees externas; criar por base ou branch disponível, conferir isolamento por commit e recusar remoção principal, bloqueada, suja ou em uso.

Evidências e commits: [registro de execução](../execution.md).

## Answer

Execução: resolved. Codex e Claude Code escreveram `agent-proof.txt` pelos próprios modos de shell, em duas worktrees do mesmo repositório. O commit feito pelo painel gravou `claude-local` apenas em `phoenix-ui`; `external` manteve `codex-local` fora do índice, sem mudança de HEAD. A troca imediata de aba durante a abertura de um patch de 20 mil linhas não reaproveitou os dados do contexto anterior.

## Comments

`32f881b` — Uma worktree criada pelo painel e uma criada externamente preservaram índices, arquivos e HEAD independentes após commit em somente uma delas. Codex e Claude Code abriram em caminhos distintos; o consentimento do Codex foi solicitado ao usuário, e a confirmação independente do Claude permaneceu sem resposta. Verificados branch ocupada, branch existente disponível, colisão de destino, worktree bloqueada, sessão ativa, edição, índice, arquivo não rastreado e cancelamento. Remoção confirmada preservou a branch. Correção integrada testada com confirmações nativas consecutivas.

Na verificação integrada subsequente, o usuário autorizou separadamente a confiança do Claude Code no repositório descartável. Nenhum prompt de trabalho foi submetido ao modelo; a CLI Claude Code exibiu espontaneamente um comentário após o comando Bash. Não se verificou consumo de cota.
