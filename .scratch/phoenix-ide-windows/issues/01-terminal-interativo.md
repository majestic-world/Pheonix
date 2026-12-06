# 01: Operar PowerShell e as três CLIs no terminal GPUI

Status: ready-for-agent

Fonte: [spec](../spec.md), histórias 1, 7–10, 13–17.

Bloqueado por: Nenhum.

## Aceite pela janela

Validar ConPTY, entrada ABNT2, colagem, seleção, rolagem, resize e interrupção na janela; operar e encerrar Codex, Claude Code e Oh My Pi reais.

Evidências e commits: [registro de execução](../execution.md).

## Answer

Execução: resolved. Terminal aceito na janela Windows, incluindo menus, acentos, colagem de duas linhas e redimensionamento nos três agentes reais.

## Comments

`be72915` — Operados os menus das três CLIs reais em ConPTY. Entrada acentuada, status de saída, seleção/cópia, rolagem, interrupção e colagem multilinha observados. PowerShell 7 e Windows PowerShell 5.1 verificaram o diretório inicial pelo sistema de arquivos. A correção integrada de Shift+Tab foi conferida com `Console.ReadKey`: `Tab:Shift`.
