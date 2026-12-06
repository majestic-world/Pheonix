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

- Em **Projetos**, use **+** para cadastrar uma pasta. Cada projeto mantém suas próprias abas e recupera a aba selecionada quando você volta a ele. `Ctrl+T` ou **+** na barra de abas abre um novo PowerShell na pasta do projeto. O seletor de agentes continua disponível no cabeçalho; `Ctrl+1` a `Ctrl+4`, com foco no terminal, abrem PowerShell, Codex, Claude Code e Oh My Pi. PowerShell prefere `pwsh` e recorre a `powershell` se necessário.
- **Preferências** permite selecionar o executável de cada ferramenta ou voltar a usar `PATH`. As preferências ficam em `%LOCALAPPDATA%\Phoenix IDE\projects.json`. Reabrir o Phoenix não relança processos.
- A barra central reúne terminais, arquivos e comparações Git. Fechar uma aba de terminal em execução pede confirmação; alternar abas ou projetos não encerra o processo. `Ctrl+C` interrompe o programa, `Ctrl+Shift+C` copia a seleção e `Ctrl+V` cola.
- Em **Arquivos**, clique em um arquivo para abri-lo em uma aba central. Arquivos de texto UTF-8 de até 1 MiB abrem no editor: `Ctrl+S` ou **Salvar** gravam o arquivo mantendo as quebras de linha e o BOM originais, e fechar uma aba com alterações não salvas pede confirmação. Arquivos maiores mostram os primeiros 16 KiB, somente leitura. Clicar novamente no mesmo caminho seleciona a aba já aberta. O editor e o diff usam as mesmas cores de sintaxe para Rust, JavaScript, TypeScript (inclusive JSX/TSX), JSON, Python, PHP, HTML, CSS e TOML.
- O botão direito na árvore abre o menu de arquivos: no espaço vazio ou em uma pasta, **Novo arquivo** e **Nova pasta**; em um item, **Renomear** e **Mover para a Lixeira** (com confirmação), além de **Mostrar no Explorador de Arquivos**, **Copiar caminho** e **Copiar caminho relativo**. Renomear acompanha as abas abertas; excluir fecha as abas dos arquivos removidos.
- **Git** mantém a lista de alterações no inspetor. Clique em um caminho para abrir sua comparação em uma aba central: arquivos modificados mostram **Antes** à esquerda e **Depois** à direita; novos ocupam toda a largura. A comparação preparada (HEAD → índice) é separada da não preparada (índice → pasta de trabalho). Preparar, despreparar e criar commit continuam no inspetor, sem push.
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
