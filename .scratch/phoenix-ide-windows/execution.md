# Execução — Phoenix IDE

Fonte: [spec.md](spec.md). Checkout: `C:/Workspace/Phoenix IDE`, branch `main`, base_sha: `65cd80e9e86f7a8c9ef1d40704cc90c43f9a72d1`. Índice e árvore limpos no início.

Fronteira confirmada: janela Windows; PowerShell, Git e contadores do SO são verificadores externos. Sem API de teste interna.

01 — implementado localmente em `be72915fed`, após operar menus das três CLIs em ConPTY. Janela real: PowerShell 7.6.10 verificou diretório com espaço, `&` e acento por arquivo sentinela; seleção copiou `ação çã`, Ctrl+C interrompeu `Start-Sleep`, colagem multilinha preservou a ordem, rolagem e menu do Codex após resize observados. Codex 0.174.0 de distribuição npm temporária; Claude Code 2.1.337; Oh My Pi 19.4.5. Não foram enviadas mensagens a modelos. Build: `cargo build --locked --bin phoenix`. O encerramento definitivo e testes cruzados dependem da validação integrada.

Ordem restante: 02 projetos e sessões → 03 revisão e commit → 04 worktrees → 05 distribuição e revisão.
