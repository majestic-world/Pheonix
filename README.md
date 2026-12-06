# Phoenix IDE

Ambiente desktop local para Windows 11 x64. O Phoenix hospeda as interfaces de terminal originais do PowerShell, Codex, Claude Code, Oh My Pi e OpenCode. A janela usa Rust e GPUI, sem Electron ou WebView.

## Executar

Com o Rustup, o compilador MSVC x64 e o Windows SDK instalados, abra um PowerShell na raiz:

```powershell
cargo build --locked --release --bin phoenix
.\target\release\phoenix.exe
```

O Rustup usa a versão indicada em `rust-toolchain.toml`. Git for Windows é necessário para o painel Git; o terminal funciona sem Git. Instale separadamente as CLIs que pretende usar. O Phoenix não instala agentes nem gerencia suas credenciais.

## Usar

- Em **Projetos**, use **+** para cadastrar uma pasta. Cada projeto mantém suas próprias abas e recupera a aba selecionada quando você volta a ele. `Ctrl+Shift+T` ou **+** na barra de abas abre um novo PowerShell na pasta do projeto (`Ctrl+T` também, fora do terminal). Com foco no terminal, `Ctrl+1` a `Ctrl+5` abrem, na ordem, PowerShell, Codex, Claude Code, Oh My Pi e OpenCode. No seletor **Nova sessão**, **OpenCode** aparece logo após **Oh My Pi** e executa `opencode2` na pasta do projeto.
- No terminal, as teclas chegam ao programa como no Windows Terminal, com todos os modificadores, então os atalhos de Codex, Claude Code e Oh My Pi funcionam (`Ctrl+T`, `Alt+V`, `Shift+Enter`, `Shift+Tab`, `Ctrl+←`…). `Ctrl+V` cola o texto da área de transferência. Se você copiar uma captura de tela, o Phoenix salva a imagem em um arquivo temporário e cola o caminho sem pressionar Enter. Assim, o Claude Code pode anexá-la mesmo quando iniciado pelo PowerShell. O arquivo é removido ao fechar a aba do terminal. `Ctrl+C` copia a seleção quando há uma e, sem seleção, interrompe; `Ctrl+Shift+C` sempre copia.
- Com `Ctrl` pressionado, caminhos de pastas e arquivos que existem no disco ficam sublinhados no terminal, inclusive com espaços (como o do prompt) ou seguidos de `:linha:coluna`. `Ctrl+clique` abre a pasta no Explorador de Arquivos ou mostra o arquivo selecionado na pasta dele. Caminhos relativos partem da pasta do projeto.
- **Preferências** (ou `Ctrl+,`) abre uma página no painel central:
  - **Interface dos agentes**: **Terminal** é o padrão. **Chat** abre novas sessões do Codex, Claude Code, Oh My Pi e OpenCode com uma conversa nativa na pasta do projeto. A mudança não converte abas abertas nem afeta o PowerShell. O chat usa os executáveis configurados em **Caminhos CLI**.
  - **PowerShell**: escolha entre PowerShell 7 e Windows PowerShell 5.1, com a versão e o caminho de cada um. A escolha é pela família e o executável é procurado a cada nova aba, então atualizar de 7.5 para 7.6 não exige nada. Sem o 7 instalado, um alerta oferece o download e o comando `winget`; sem escolha, o Phoenix usa o 7 quando existe. Se a família escolhida sumir, a aba abre com a outra e avisa.
  - **Worktrees**: a pasta das novas worktrees (`%USERPROFILE%\phoenix` por padrão).
  - **Caminhos CLI**: o executável de cada ferramenta, ou `PATH`.
  - **Tema**: por enquanto só o escuro; os outros aparecem como "Em breve".

  As preferências ficam em `%LOCALAPPDATA%\Phoenix IDE\projects.json`. Reabrir o Phoenix não relança processos.
- No chat, o seletor ao lado de **Enviar** permite buscar o **modelo** pelo nome e escolher o **nível de raciocínio**, quando o agente oferece essas opções. **Mais opções** reúne os demais ajustes. Use `Enter` para enviar e `Shift+Enter` para quebrar a linha. Expanda um raciocínio ou uma ferramenta para ler os detalhes; contexto, tokens e custo aparecem quando o agente os informa. Interromper um turno não exige fechar a aba. O histórico exibido pelo Phoenix fica na aba durante a sessão, não é restaurado ao reiniciar.
- Cada turno mostra **Trabalhando há…** enquanto está em andamento. Raciocínio e ferramentas aparecem à medida que o agente publica os eventos. Ao terminar, **Trabalhou por…** guarda a duração e permite reabrir a atividade sem ocultar a resposta.
- No chat, `Ctrl+V` cola uma imagem no ponto do cursor como `[Imagem #1]`, com uma miniatura acima da mensagem. O **×** remove o anexo; ao enviar, o agente recebe texto e imagens na ordem dos marcadores. A colagem depende do suporte a imagens do agente.
- A barra central reúne terminais, arquivos e comparações Git. Fechar uma aba de terminal em execução pede confirmação; alternar abas ou projetos não encerra o processo.
- O botão direito em uma aba oferece **Fechar**, **Fechar outras**, **Fechar à direita** e **Fechar todas**; quando isso encerraria sessões em execução ou perderia arquivos não salvos, uma única confirmação lista o que será perdido. O botão direito no nome de um projeto oferece **Remover da lista**: o projeto e suas worktrees saem da barra sem que nada seja apagado do disco, e as abas dele são fechadas (com confirmação se houver sessões em execução ou arquivos não salvos).
- **Recursos**, no centro do rodapé entre a branch e a pasta, mostra o uso de CPU e memória do Phoenix e das sessões abertas, inclusive as de outros projetos. Expanda uma pasta para ver suas sessões. As abas abertas como agentes ficam separadas das abas de PowerShell; os processos iniciados dentro de uma sessão contam para essa sessão. O painel atualiza a cada dois segundos enquanto está aberto. `Esc` fecha o painel.
- O painel direito abre em **Arquivos**. Selecione **Dividido** ao lado de **Git** para ver a árvore de arquivos na metade superior e o Git na inferior. Clique em **Arquivos** ou **Git** para voltar a uma única visualização.
- Em **Arquivos**, clique em um arquivo para abri-lo em uma aba central. Arquivos de texto UTF-8 de até 1 MiB abrem no editor: `Ctrl+S` ou **Salvar** gravam o arquivo mantendo as quebras de linha e o BOM originais, e fechar uma aba com alterações não salvas pede confirmação. Arquivos maiores mostram os primeiros 16 KiB, somente leitura. Clicar novamente no mesmo caminho seleciona a aba já aberta. O editor e o diff usam as mesmas cores de sintaxe para Rust, JavaScript, TypeScript (inclusive JSX/TSX), JSON, Python, PHP, HTML, CSS e TOML.
- Arquivos Markdown (`.md`) abrem formatados: títulos, listas, citações, código, tabelas e links. **Editar** troca para o editor e **Visualizar** volta à formatação, já com o que foi digitado.
- O botão direito na árvore abre o menu de arquivos: no espaço vazio ou em uma pasta, **Novo arquivo** e **Nova pasta**; em um item, **Renomear** e **Mover para a Lixeira** (com confirmação), além de **Mostrar no Explorador de Arquivos**, **Copiar caminho** e **Copiar caminho relativo**. Renomear acompanha as abas abertas; excluir fecha as abas dos arquivos removidos.
- **Git** mostra a branch, quanto ela está à frente ou atrás do upstream e o total de linhas alteradas. As alterações aparecem em **Preparadas**, **Alterações** e **Commitado na branch** (desde a base, como `origin/main`), cada arquivo com a cor e a letra do status e as linhas adicionadas e removidas. Clique em um arquivo para abrir sua comparação em uma aba central: arquivos modificados mostram **Antes** à esquerda e **Depois** à direita; novos ocupam toda a largura. Os botões **+** e **−** preparam ou despreparam um arquivo ou a seção inteira: o arquivo muda de seção na hora, e cliques seguidos entram em fila. O botão direito oferece também descartar alterações (arquivos novos vão para a Lixeira), copiar o caminho e mostrar no Explorador. **Commit** (ou Enter na mensagem) commita o que está preparado; sem nada preparado, commita todas as alterações, como o VS Code. **Publicar branch**/**Enviar** fazem o push.
- Numa pasta sem repositório, **Git** oferece **Iniciar repositório**, que roda `git init` e `git branch -M main`. Um `git init` feito no terminal também é percebido na hora, e o projeto passa a listar suas worktrees.
- As setas ao lado do nome da branch trocam de branch: a lista traz as locais e as remotas que ainda não têm cópia local (escolher uma remota cria a branch local que a acompanha). Alterações que não colidem vão junto, como no `git switch`. **Nova branch…** cria uma a partir do commit atual. O menu **⋯** tem também **Guardar alterações** (stash, inclusive arquivos novos), **Reaplicar alterações guardadas** e **Descartar todas as alterações**, que pede confirmação e manda os arquivos novos para a Lixeira.
- A seta ao lado de **Commit**, e o menu do **Push**, oferecem **Commit amend**: leva as alterações para o último commit e usa a mensagem digitada, ou mantém a anterior se a caixa estiver vazia. Se o commit já foi enviado, o Phoenix pede confirmação, porque o próximo envio precisará de push forçado.
- Com tudo commitado, a caixa de commit vira o botão **Push** (ou **Publicar branch**, sem upstream, e **Pull**, quando só há commits a receber); ele fica desativado quando a branch está em dia. A seta ao lado abre **Push**, **Pull** (só avanço rápido) e **Fetch**.
- Abaixo das alterações, **Commits** começa recolhida e, assim, só conta os commits ainda não enviados; a lista é lida ao abrir a seção. Clique no cabeçalho para mostrar ou ocultar os últimos 300 commits da branch, do mais novo ao mais antigo. Cada linha mostra a mensagem, o autor e as branches que apontam para o commit; a dica mostra o e-mail, o hash e a data. Commits ainda não enviados a nenhum remoto ganham ponto e seta laranja, e o total aparece no cabeçalho (↑N), junto à branch e no botão **Push**. Clique em um commit para ver os arquivos que ele alterou e em um arquivo para abrir a comparação com o commit anterior; o botão direito copia o hash ou a mensagem.
- A árvore de **Arquivos** usa as mesmas cores de status, e pastas com alterações ganham um ponto. Arquivos alterados fora do Phoenix atualizam a árvore e o Git sozinhos: o observador de arquivos agrupa cada rajada de escritas em uma atualização, nunca roda o Git duas vezes em menos de 1 segundo (mais, em repositórios lentos) e faz uma verificação de segurança a cada minuto enquanto a janela está ativa.
- Em **Projetos**, cada projeto lista suas worktrees pelo nome da branch, inclusive as criadas fora da IDE; a principal tem o ícone de casa. A inicial do projeto ganha a cor de destaque quando a pasta aberta pertence a ele, e um ponto verde conta as sessões em execução (no cabeçalho, quando a lista está recolhida). Clique em uma worktree para abrir o projeto na pasta dela, e no nome do projeto para recolher ou expandir a lista. O **+** do projeto, visível ao passar o mouse, abre **Criar worktree**: informe o nome, a branch base (por padrão a branch principal do remoto, como `origin/main`, atualizada antes de criar) e o local, que por padrão é `<pasta das worktrees>\<projeto>\<nome>` (veja **Preferências**). O nome vira a pasta e a branch nova; espaços e símbolos viram `-`. `Enter` ou `Ctrl+Enter` cria e abre a worktree; `Esc` cancela. Ao passar o mouse sobre uma worktree, a lixeira remove-a com confirmação e preserva a branch; a principal, as bloqueadas, as sujas e as com sessão ativa não são removidas.

## Verificação no Windows

Os cenários em `tests/*.mjs` recebem o adaptador de automação de janela `computer` do omp. `verifyPowerShell` usa um arquivo sentinela para conferir o diretório inicial. `verifyIndex` lança o Phoenix com preferências isoladas, interage com o painel e confere o índice com Git. `measureInteraction` prepara uma worktree temporária, quatro terminais e um diff de 20 mil linhas. Execute os cenários de janela separadamente, a partir da raiz, sem outra janela do mesmo executável. Os cenários de medição usam a disposição de referência a 100% de escala e exigem a janela descoberta.

`verifyChat` usa um agente ACP de teste local, sem rede ou credenciais, para verificar os dois modos de abertura, a mudança de configuração, uma rajada de 1.000 fragmentos, a recusa de uma permissão e o cancelamento de um turno.

Para medir abertura a quente sem agentes, forneça uma pasta de trabalho e um diretório temporário de preferências vazio:

```powershell
$profileDir = Join-Path $env:TEMP ([guid]::NewGuid())
New-Item -ItemType Directory $profileDir | Out-Null
.\tests\window-timing.ps1 -Executable (Resolve-Path .\target\release\phoenix.exe) -Directory $PWD -ProfileRoot $profileDir -Samples 20
```

O cronômetro para quando a janela apresenta a resposta ao clique, não quando o comando de entrada retorna. As medições de interação usam uma célula de terminal colorida como confirmação visível da tecla e da troca de aba.
