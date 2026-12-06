# Phoenix IDE

Ambiente desktop local para Windows 11 x64. O Phoenix hospeda as interfaces de terminal originais do PowerShell, Codex, Claude Code e Oh My Pi. A janela usa Rust e GPUI, sem Electron ou WebView.

## Executar

Com o Rustup, o compilador MSVC x64 e o Windows SDK instalados, abra um PowerShell na raiz:

```powershell
cargo build --locked --release --bin phoenix
.\target\release\phoenix.exe
```

O Rustup usa a versão indicada em `rust-toolchain.toml`. Git for Windows é necessário para o painel Git; o terminal funciona sem Git. Instale separadamente as CLIs que pretende usar. O Phoenix não instala agentes nem gerencia suas credenciais.

## Usar

- Em **Projetos**, use **+** para cadastrar uma pasta. No centro, escolha PowerShell, Codex, Claude Code ou Oh My Pi; durante uma sessão, o **+** do cabeçalho abre o seletor novamente. `Ctrl+1` a `Ctrl+4`, com foco no terminal, também abrem essas ferramentas. PowerShell prefere `pwsh` e recorre a `powershell` se necessário.
- **Preferências** permite selecionar o executável de cada ferramenta ou voltar a usar `PATH`. As preferências ficam em `%LOCALAPPDATA%\Phoenix IDE\projects.json`. Reabrir o Phoenix não relança processos.
- A lista **Sessões** alterna entre pseudoconsoles independentes. `Ctrl+C` interrompe o programa; arraste para selecionar e use `Ctrl+Shift+C` para copiar. `Ctrl+V` cola. Encerrar uma sessão em execução ou sair do aplicativo pede confirmação.
- No inspetor à direita, **Arquivos** acompanha a pasta selecionada e permite expandir diretórios e consultar arquivos sem editá-los. Os controles de painel no cabeçalho liberam espaço para o terminal.
- **Git** mostra a branch e as alterações da worktree. Selecione um arquivo para revisar o diff unificado ou dividido, preparar ou despreparar. O commit inclui somente o índice e não faz push. Hooks e assinatura continuam a cargo do Git.
- **Worktrees** lista também checkouts criados fora da IDE. Abra um contexto existente ou crie um com branch nova e base, ou com branch local disponível. Remover uma worktree exige confirmação e preserva a branch; a principal, as bloqueadas, as sujas e as com sessão ativa não são removidas.

## Verificação no Windows

Os cenários em `tests/*.mjs` recebem o adaptador de automação de janela `computer` do omp. `verifyPowerShell` usa um arquivo sentinela para conferir o diretório inicial. `verifyIndex` lança o Phoenix com preferências isoladas, interage com o painel e confere o índice com Git. `measureInteraction` prepara uma worktree temporária, quatro terminais e um diff de 20 mil linhas. Execute os cenários de janela separadamente, a partir da raiz, sem outra janela do mesmo executável. Os cenários de medição usam a disposição de referência a 100% de escala e exigem a janela descoberta.

Para medir abertura a quente sem agentes, forneça uma pasta de trabalho e um diretório temporário de preferências vazio:

```powershell
$profileDir = Join-Path $env:TEMP ([guid]::NewGuid())
New-Item -ItemType Directory $profileDir | Out-Null
.\tests\window-timing.ps1 -Executable (Resolve-Path .\target\release\phoenix.exe) -Directory $PWD -ProfileRoot $profileDir -Samples 20
```

O cronômetro para quando a janela apresenta a resposta ao clique, não quando o comando de entrada retorna. As medições de interação usam uma célula de terminal colorida como confirmação visível da tecla e da troca de aba.
