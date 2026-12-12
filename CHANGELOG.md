# Changelog

## 0.14

### Limites de uso
- O painel mostra o saldo do Codex sem casas decimais, como **6.639 créditos**. Se o limite de 5 horas acabar e ainda houver créditos, o rodapé mostra o saldo no lugar de 100%.

### Agentes
- Em **Preferências → Geral**, ative **Retomar sessões de agentes** para reabrir as conversas do último projeto ao iniciar o Phoenix. As dos demais projetos só são retomadas quando você os abre. A opção vem desligada.

### Terminal
- Abas e painéis do PowerShell fecham sem confirmação, mesmo com comandos em execução. Só sessões de agentes em execução pedem confirmação ao fechar.

## 0.13

### Git
- Na lista **Commits**, o ponto e a mensagem aparecem em azul para commits enviados e em violeta para commits ainda não enviados. Os não enviados também têm uma seta violeta.
- No modo **Split**, arraste a divisória entre **Arquivos** e **Git** para ajustar a altura dos painéis. **Restaurar divisão padrão** volta às duas metades iguais. O ajuste de altura não é salvo.
- O painel Git não reserva espaço em branco após avisos curtos. Durante um **Push** ou ao publicar uma branch, o botão fica desativado e só aparece mensagem se o envio falhar.
- A janela de resultado de **Merge local** oferece **Fazer push** para enviar a branch que recebeu o merge ao remoto que ela acompanha, sem trocar de branch ou worktree. **OK** continua fechando sem enviar.

## 0.12

### Terminal
- As abas de PowerShell e Oh My Pi voltam a mostrar o terminal assim que o programa produz saída, sem ficar em branco ao abrir ou reabrir uma sessão.

## 0.11

### Limites de uso
- Novo botão **Limites** no rodapé, ao lado de **Recursos**: mostra quanto do plano do Claude e do Codex já foi usado, pela janela mais apertada de cada um, com destaque a partir de 80% e de 95%. O painel **Limites de uso** detalha as janelas de 5 horas, semanal e semanal por modelo, com o percentual, quando cada uma renova e o plano da conta. Os números vêm dos provedores, com o login que o Claude Code e o Codex CLI já têm, e acompanham os chats abertos durante os turnos.
- O Phoenix consulta ao abrir, a cada 15 minutos com a janela ativa e ao voltar para ela; **Atualizar** respeita um intervalo mínimo por provedor e a pausa que o provedor pedir. Sem login, com login por chave de API ou sem o CLI instalado, o painel explica por que não há números.
- Os limites do Claude continuam aparecendo depois que o login do Claude Code vence: o Phoenix usa o login da Anthropic do Oh My Pi, que ele mantém em dia. Quem usa o Claude pelo Oh My Pi não precisa mais abrir o Claude Code para os números voltarem.
- Em **Preferências → Agentes → Limites de uso**, desligue a consulta de cada provedor; o Phoenix deixa de consultá-lo e apaga os dados guardados.
- O painel não mistura janelas de contas diferentes do Claude nem deixa uma consulta antiga apagar dados mais recentes do chat. Desligar um provedor cancela as consultas, preservando a pausa que ele pedir. Respostas inválidas não travam o painel.

### Projetos e workspaces
- **Excluir workspace** agora pergunta o que fazer com os projetos dele: **Mover para a raiz** os mantém na lista, fora do workspace, e **Remover projetos** os tira da lista junto com o workspace. Nada é apagado do disco; se houver terminais em execução ou arquivos não salvos nesses projetos, o Phoenix lista o que será perdido e pede confirmação antes de remover.
- No diálogo **Excluir workspace**, é possível escolher **Remover projetos** pelo teclado.
- **F3** agora fecha **Pesquisar projetos** quando a pesquisa já está aberta.

### Terminal
- As abas de terminal podem ser divididas em painéis, como no Orca: `Ctrl+\` abre um PowerShell à direita e `Ctrl+Shift+\` abaixo, também pelo botão direito na aba. Cada painel tem o próprio shell, um cabeçalho com os botões de dividir e fechar, e as divisões podem ser aninhadas e redimensionadas arrastando a faixa entre os painéis. As divisões não são restauradas ao reabrir o Phoenix.
- Quando o Phoenix era aberto pelo instalador (opção “Executar o Phoenix IDE” ao final da instalação ou da atualização), os terminais, agentes e limites de uso não encontravam programas instalados por junções do usuário, como o Codex CLI (`codex` não reconhecido, “Codex não encontrado”). O instalador não repassa mais essa restrição ao Phoenix.
- Os painéis mantêm espaço para os controles e o terminal ao redimensionar. O mouse opera no painel sob o ponteiro, o texto em composição fica na sessão de origem e as confirmações listam todos os painéis que serão encerrados. A aba só aparece como encerrada quando todos os painéis terminam. Reexecutar uma tarefa respeita o tamanho do painel **Executar**.

### Preferências
- A página de Preferências agora é dividida nas abas **Geral**, **Agentes**, **Terminal** e **Aparência**, em vez de uma lista longa. A última aba usada volta ao reabrir a página, e cada aba guarda a própria rolagem.
- O topo das Preferências deixou de mostrar o caminho completo do arquivo e ganhou **Abrir pasta**, que abre no Explorador a pasta onde o Phoenix guarda seus dados.
- A rolagem de cada aba é restaurada mesmo após fechar as Preferências. **Abrir pasta** funciona antes do primeiro salvamento, e o Phoenix só procura as versões instaladas do PowerShell ao visitar a aba **Terminal**.

### Interface
- A barra de título ganhou uma fênix dourada com contornos suaves e o cursor de terminal do ícone oficial do Phoenix.
- O campo de mensagem do Chat mantém a borda discreta ao receber foco, sem o contorno branco.
- O campo de mensagem do commit também mantém a borda discreta ao receber foco no painel Git.
- No Chat do Oh My Pi, o painel **Tarefas** some 60 segundos depois que todas as tarefas forem concluídas ou abandonadas. Tarefas em aberto e subagentes continuam visíveis.
- O Chat agora mostra **Aguardando o agente…** enquanto espera o primeiro sinal de resposta. Se o envio não for confirmado em 2 minutos, ou o cancelamento de um envio pendente não for respondido em até 10 segundos, a sessão é encerrada. O rascunho não confirmado pode ser recuperado em um novo Chat, sem reenvio automático.

## 0.10

### Projetos e workspaces
- Nova pesquisa de projetos, inspirada no Search Everywhere do IntelliJ: abra com **F3** (também com foco no terminal, no editor ou no navegador) ou com a lupa no cabeçalho, ao lado do navegador. Ela procura entre os projetos e worktrees da lista pelo nome, branch, workspace ou pasta, inclusive os ocultos pelo filtro de favoritos. As abas **Tudo**, **Projetos** e **Worktrees** alternam com Tab; ↑↓ navegam e Enter abre a pasta, expandindo o projeto e o workspace na lista.
- Ao remover todos os projetos, a pasta que ficava aberta (como a pasta do usuário) não aparece mais presa na lista. Pastas fora dos projetos só aparecem enquanto têm abas abertas, e o menu de contexto delas ganhou **Fechar pasta**.
- Sem projetos, os painéis **Arquivos** e **Git** não leem mais a pasta do usuário: mostram “Nenhum projeto aberto” até que um projeto seja adicionado.

### Git
- Ao abrir a comparação de um arquivo, a visualização rola até a primeira diferença e a deixa centralizada, com linhas de contexto acima, em vez de começar no topo do arquivo. Clicar de novo no arquivo volta à primeira diferença.
- Novo **Gerenciar branches…** no menu `⋯` do Git: lista as branches locais e as que só existem no remoto, com o último commit e etiquetas como “principal”, “aberta”, “worktree” e “não mesclada”. A lixeira exclui a branch local e, se marcado, também no remoto (GitHub), após uma confirmação que avisa quando a branch ou sua cópia remota têm commits fora da principal. A branch principal (inclusive de remotos que não se chamam `origin`), a aberta e as abertas em outra worktree ficam protegidas. Se a branch mudou desde a listagem, ou se a cópia remota avançou desde o último fetch, nada é apagado; uma tag de mesmo nome nunca é atingida.

### Interface
- O fundo escurecido das janelas de diálogo agora cobre também a barra de título. Arrastar a janela e os botões de minimizar, maximizar e fechar continuam funcionando com um diálogo aberto.

### Skills
- `phoenix-code-review` gasta menos tempo e tokens sem perder rigor: o coordenador mapeia o escopo uma vez e os revisores partem desse mapa, o número de revisores acompanha o tamanho da mudança (um só para commits e funcionalidades pequenas), cada um começa pelo diff e investiga com profundidade limitada, sem cortar o fluxo de uma funcionalidade até o armazenamento, e todos aplicam as quatro análises. Os revisores passam pistas ao dono de cada área por um registro compartilhado e, quando não podem gravar arquivos (como no Codex somente leitura), pela própria resposta; o coordenador recolhe as pistas pendentes e confere as linhas citadas antes de cada achado entrar na tabela. Só conta como consenso o achado que dois revisores sustentaram com evidência própria. O relatório continua na mesma tabela P0–P3.

## 0.9

### Projetos e workspaces
- Projetos que são subpastas do mesmo repositório Git não compartilham mais a linha `main`. Cada projeto mostra uma linha por worktree, que abre a própria subpasta dentro dela e só destaca esse projeto. Antes, clicar em `main` de um deles abria a pasta do repositório inteiro e marcava todos ao mesmo tempo. Uma worktree criada a partir desse projeto também abre na subpasta dele.
- Na lista de projetos, as linhas de branch e worktree ficam recuadas 12 px em relação ao nome do projeto, deixando claro a qual projeto pertencem.

## 0.8

### Arquivos
- Clicar em uma imagem na árvore abre a prévia na aba central, mantendo as proporções.
- Markdown e SVG abrem com o código à esquerda e a prévia à direita. É possível mostrar só o código ou só a prévia sem perder o rascunho; ao fechar e reabrir o arquivo, a aba volta ao modo dividido.
- O editor destaca a sintaxe de Markdown e SVG. No cabeçalho, os ícones de código, divisão e olho alternam entre os três modos, com espaço acima e abaixo do grupo.
- Na aba e no cabeçalho do visualizador, arquivos com alterações não salvas aparecem em negrito com `*` após o nome. Ao salvar, o nome volta ao normal, sem o texto “Salvo”.
- No editor, o botão **Salvar** tem a mesma altura dos botões de visualização (28 px) e cantos com raio de 4 px.
- A árvore de arquivos, as abas de documentos e a lista de alterações do Git usam ícones por nome e extensão. Pastas abertas e fechadas têm ícones distintos; arquivos desconhecidos mantêm um ícone genérico.
- As pastas de código-fonte (`src`) e desenvolvimento (`dev`) mantêm suas cores e não exibem mais o símbolo `</>`, tanto abertas quanto fechadas.
- Em **Preferências → Ícones de arquivos e pastas**, agora é possível voltar ao estilo clássico. Os ícones por tipo continuam sendo o padrão; a escolha é aplicada na hora e mantida ao reabrir o Phoenix.
- No cabeçalho de **Arquivos**, o ícone da pasta do projeto aparece sem a caixa de fundo, mantendo a cor e o alinhamento.
- `Ctrl+S` salva também no modo **Prévia**. Renomear um arquivo aberto atualiza o realce de sintaxe sem perder o rascunho, e a prévia Markdown reutiliza o texto enquanto ele não muda.
- Ao comparar versões recuperáveis de um SVG, a prévia acompanha a versão selecionada. A IDE limita o trabalho de converter e desenhar SVGs complexos.
- Textos que começam com uma assinatura de imagem, como `GIF89a`, continuam editáveis quando não têm extensão de imagem e o conteúdo não pode ser decodificado como imagem.
- Os ícones consideram a pasta pai, reconhecem maiúsculas e minúsculas também em extensões não ASCII e usam resolução adequada à escala da janela.

## 0.7

### Chat
- Saídas de ferramenta, diffs e mensagens de erro ou de diagnóstico do agente param em 256 KiB por item no chat, com um aviso de corte. Sessões longas com comandos verbosos ou arquivos grandes usam menos memória, e um agente que escreve muito no stderr não deixa mais a conversa lenta.
- Fechar uma aba de chat libera a memória das imagens coladas nela.

### Terminal
- Em Preferências → Histórico do terminal, escolha quantas linhas cada terminal guarda para rolar de volta: 1.000, 5.000, 10.000 (padrão) ou 20.000. A escolha vale também para os terminais já abertos; menos linhas usam menos memória e deixam o redimensionamento mais leve.

### Skills
- `phoenix-clean-repository` não chama mais um subagente para revisar a seleção e a documentação final. O próprio agente revisa o que descarta e o que preserva com as fontes abertas, e a limpeza termina mais rápido.

## 0.6

### Skills
- `phoenix-start-repository` agora cria o `.gitattributes` com `* text=auto eol=lf`, evitando diffs fantasmas no Git causados por diferenças de fim de linha (CRLF/LF).

### Interface
- Arquivos e pastas ignorados pelo Git, como `target` e `dist` quando estão no `.gitignore`, aparecem com nomes e ícones em cinza mais escuro na árvore sem deixar de ser navegáveis.
- O ícone do botão de execução (`F1`) fica verde só enquanto a tarefa roda; quando ela termina com sucesso, volta à cor normal sem precisar fechar a aba do terminal. Falhas continuam em vermelho.
- O topo do explorador mostra só o nome da pasta, alinhado ao ícone, sem o caminho completo embaixo.

## 0.5

### Interface
- As abas do projeto agora têm cantos com raio de 4 px, inclusive no foco pelo teclado.
- O Gerenciador de recursos mostra a CPU e a memória do navegador WebView2 separadas do Phoenix, sem contar os processos compartilhados mais de uma vez.

### Navegador de projeto
- A barra preserva o que você está digitando ao receber redirecionamentos e aceita o primeiro endereço durante a inicialização. Caminhos como `C:\Meu Projeto\README.md` não vão para o Google; buscas como `CI/CD para iniciantes` continuam funcionando.
- A aba permite tentar novamente após o encerramento inesperado do WebView2. Os atalhos de nova aba funcionam com foco na página, e a paleta de cores tem precedência sobre o navegador.
- Trocar de dispositivo, inclusive ao voltar ao Desktop, recarrega a página automaticamente com o novo perfil. O MacBook simula o layout horizontal sem rotação; a orientação informada pelo WebView2 e a detecção de toque podem depender do dispositivo Windows.
- **Selecionar elemento** preserva o alvo mesmo em páginas com URL longa, melhora nomes e HTML de controles e só confirma a cópia quando a área de transferência é atualizada.
- Ao colar várias linhas em um terminal sem colagem protegida, revise e confirme antes de enviá-las. Colar contexto de página no chat do Codex não seleciona skills por conta própria.

## 0.4

### Navegador de projeto
- Abra várias abas de navegador por projeto. Cada aba mantém sua página e seu histórico. A visualização usa o WebView2 do Windows, com modo Desktop ou emulação de iPhone, iPad e MacBook.
- A barra de endereço abre links e pesquisa texto no Google. Endereços sem protocolo, como `localhost:3000`, usam HTTP; um `https://` explícito é preservado.
- **Selecionar elemento** copia HTML, estilos e seletor. Cole no chat ou terminal de sua escolha; não é necessário ter um agente aberto.

### Interface
- O botão `+` abre o menu **Nova aba** para escolher PowerShell, um agente ou o navegador. `Ctrl+T` continua abrindo o PowerShell diretamente.

### Executar
- O indicador do `F1` gira apenas durante a preparação da tarefa. O botão volta a mostrar o ícone de execução verde quando a tarefa entra em execução ou termina com sucesso; em caso de falha, o ícone fica vermelho.

### Skills para agentes
- Cinco skills para configurar repositórios (`phoenix-start-repository`), planejar (`phoenix-create-plan`), implementar planos (`phoenix-implement-plan`), revisar código (`phoenix-code-review`) e limpar a pasta `.scratch` (`phoenix-clean-repository`).
- Instale com `npx skills add majestic-world/Phoenix` e atualize com `npx skills update`.
- A partir da versão 1.1.0, `phoenix-start-repository` inclui `@AGENTS.md` no `CLAUDE.md` para compartilhar as instruções com o Claude sem duplicá-las. Se o arquivo já existir, seu conteúdo é preservado.

### Extensões do Oh My Pi
- `phoenix-endpoint` adiciona o comando `/endpoint` para gerenciar provedores e modelos.
- `phoenix-turn-time` mostra a duração e o uso de tokens ao fim de cada turno.
- As duas extensões podem ser instaladas e atualizadas separadamente pelo marketplace Phoenix. Consulte as [instruções e a limitação conhecida no Windows](README.md#extensões-do-oh-my-pi).

## 0.3

### Projetos e workspaces
- Renomear projetos apenas no painel (a pasta no disco não muda).
- Workspaces para agrupar projetos: podem ser recolhidos, renomeados e excluídos; projetos se movem entre workspaces e a raiz pelo menu de contexto.
- Adicionar vários projetos de uma vez a partir das subpastas de uma pasta principal, com marcar todas e subpastas já adicionadas desativadas.
- Botão `+` no cabeçalho de cada workspace para adicionar um projeto direto nele.
- Projetos favoritos: estrela no menu de contexto e filtro no painel para listar só os favoritos.
- Nomes, workspaces e favoritos são mesclados quando várias instâncias salvam o perfil.

### Executar
- Botão de executar ao lado da casinha, com estados de iniciando, em execução e falha.
- Configurações de execução por projeto: Make, Cargo, npm, Gradle, Maven, Ant ou comando do PowerShell, com tarefas detectadas.
- `F1` executa a configuração ativa; se já estiver rodando, encerra a árvore de processos e executa de novo.
- Saída na aba Executar, aberta sem tirar o foco.

### Git
- Diff com faixa lateral que marca cada diferença por tipo e leva até ela ao clicar.
- Contagem de diferenças no cabeçalho com setas para anterior e próxima.
- Worktrees bloqueadas ou com a pasta apagada agora podem ser removidas.

### Atualizações
- Seção Atualizações nas Preferências com versão instalada, verificação manual e botão de atualizar.
- Consultas ao GitHub limitadas a uma a cada 10 segundos; falhas são exibidas.
- Canal de atualizações corrigido para `majestic-world/Phoenix`.

### Interface
- Diálogos com visual unificado (moldura, cabeçalho com ícone, campos, dicas, erros e rodapé).
- Botões do cabeçalho agrupados em uma barra; ícone de play substitui o de inseto.
- Barra lateral de projetos mais larga (302px em janelas largas, 270px abaixo de 1100px).
- Barras de rolagem sempre visíveis no explorador, listas do Git, Preferências, visualizador de arquivos, abas e chat.
