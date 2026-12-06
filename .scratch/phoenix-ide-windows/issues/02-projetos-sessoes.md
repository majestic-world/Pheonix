# 02: Cadastrar pastas e alternar sessões independentes

Status: ready-for-agent

Fonte: [spec](../spec.md), histórias 2–6, 11–12, 18–20, 28.

Bloqueado por: 01.

## Aceite pela janela

Preservar o diretório exato, inclusive subpastas e nomes especiais. Recuperar cadastro sem processos; testar ferramenta ausente, override, abas e fechamento confirmado.

Evidências e commits: [registro de execução](../execution.md).

## Answer

Execução: resolved. Cadastro, isolamento, reinício, configurações e cancelamento do encerramento validados localmente.

## Comments

`2475a6e` — Cadastro pela janela e restauração sem processos. Dois shells escreveram marcadores distintos após alternância; cancelar o fechamento preservou o shell. Verificados caminho explícito para `pwsh.exe` fora do PATH, projeto movido, Git e CLI ausentes, saída não zero e atualização de aba oculta. Diálogos nativos são assíncronos para que saída concorrente não encerre a janela.
