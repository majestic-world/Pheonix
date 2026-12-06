# Phoenix IDE — terminal, agentes e Git no Windows

Status: ready-for-agent

## Problem Statement

Quem desenvolve com agentes de IA precisa abrir o terminal no diretório certo, acompanhar o trabalho de cada agente e revisar o que vai entrar no próximo commit. Com várias sessões, é fácil consultar o diff de uma pasta e agir sobre outra. O usuário também relata lentidão nas ferramentas que usa como referência: trocar de agente e digitar no terminal precisam continuar rápidos mesmo quando outras sessões estão produzindo saída.

## Solution

Entregar um aplicativo desktop local para Windows 11 x64, sem Electron. O usuário cadastra uma pasta e abre PowerShell, Codex, Claude Code ou Oh My Pi diretamente nela. Para uma correção rápida, trabalha na pasta original. Para tarefas paralelas, cria ou escolhe uma worktree do Git. A janela identifica a pasta e a branch em uso e permite revisar, preparar e fazer commit das alterações naquela worktree.

Um **projeto** é a pasta cadastrada, mesmo que não seja um repositório. Um **contexto de trabalho** é a pasta original ou uma worktree escolhida. Uma **sessão** é uma instância interativa de PowerShell ou de um agente, vinculada ao seu contexto de lançamento. Duas sessões na mesma pasta compartilham os arquivos; abrir uma nova aba não cria isolamento por si só.

## User Stories

1. Como pessoa que desenvolve no Windows, quero abrir um aplicativo nativo sem Electron, para começar a trabalhar sem carregar um navegador só para usar o terminal.
2. Como desenvolvedor, quero cadastrar uma pasta local sem copiar nem importar seu conteúdo, para continuar usando os arquivos e ferramentas já existentes.
3. Como desenvolvedor que trabalha em um monorepo, quero iniciar o agente na subpasta que escolhi, para não acabar na raiz do repositório por engano.
4. Como desenvolvedor, quero abrir projetos cujos nomes tenham espaços, acentos ou `&`, para não precisar renomear diretórios para usar a IDE.
5. Como desenvolvedor, quero usar o terminal e iniciar agentes numa pasta sem Git, para trabalhar sem criar um repositório artificial.
6. Como usuário recorrente, quero reencontrar meus projetos e preferências ao reabrir a IDE, para não repetir a configuração nem relançar agentes sem intenção.
7. Como desenvolvedor, quero abrir PowerShell 7 quando disponível e Windows PowerShell quando não estiver, para usar o terminal instalado na máquina.
8. Como usuário do Codex, quero iniciar `codex` na pasta selecionada, para trabalhar com minha configuração e minha sessão interativa do Codex CLI.
9. Como usuário do Claude Code, quero iniciar `claude` na pasta selecionada, para responder aos pedidos de permissão na própria interface do agente.
10. Como usuário do Oh My Pi, quero iniciar `omp` na pasta selecionada, para usar seus comandos e menus como no terminal habitual.
11. Como usuário com uma instalação fora do padrão, quero indicar o executável de uma CLI em vez de depender apenas do `PATH`, para usar a instalação que escolhi.
12. Como desenvolvedor, quero saber qual ferramenta não foi encontrada e como apontá-la, para continuar usando as ferramentas disponíveis sem reinstalar a IDE.
13. Como titular da conta de um agente, quero que login, credenciais e aprovações continuem sob controle da CLI, para não compartilhar chaves com uma nova camada.
14. Como usuário de teclado brasileiro, quero digitar acentos, navegar com as setas e colar texto multilinha, para usar prompts e menus sem corromper a entrada.
15. Como usuário do terminal, quero selecionar, copiar e percorrer a saída recente, para recuperar erros ou trechos de uma resposta enquanto trabalho.
16. Como usuário de interfaces de terminal em tela cheia, quero redimensionar a janela e continuar vendo o cursor e os menus corretamente, para não precisar reiniciar a CLI.
17. Como usuário do terminal, quero enviar Ctrl+C ao programa em primeiro plano, para interromper a operação certa sem fechar a IDE nem afetar outra sessão.
18. Como desenvolvedor com tarefas paralelas, quero alternar entre sessões sem misturar entrada ou saída, para deixar um agente trabalhando enquanto uso outro.
19. Como desenvolvedor, quero distinguir uma sessão ativa de uma falha ao iniciar ou de um processo já encerrado, para não enviar trabalho para uma aba inativa.
20. Como usuário com processos ativos, quero ser avisado antes de encerrar uma sessão ou sair da IDE, para poder cancelar o fechamento sem perder trabalho em andamento.
21. Como revisor, quero identificar a pasta e a branch às quais o painel Git se refere, para revisar e fazer commit na worktree correta.
22. Como revisor, quero distinguir arquivos novos, alterações preparadas e alterações ainda não preparadas, inclusive no mesmo arquivo, para saber o que entrará no commit.
23. Como revisor, quero ver o diff unificado ou lado a lado e identificar renomeações e arquivos binários, para não interpretar uma mudança sem linhas de texto como ausência de mudança.
24. Como revisor, quero que o painel reflita edições e mudanças de índice feitas fora da IDE, para não revisar uma versão antiga enquanto um agente trabalha.
25. Como autor de um commit, quero preparar ou retirar um arquivo do índice sem desfazer sua edição, para controlar o conteúdo do commit sem perder trabalho.
26. Como autor de um commit, quero informar a mensagem e registrar somente o índice que revisei, para não incluir alterações posteriores nem arquivos não preparados.
27. Como autor de um commit, quero ver o motivo informado pelo Git quando um hook ou a assinatura impede a operação, para resolver o problema sem ignorar a política do repositório.
28. Como desenvolvedor, quero abrir o agente na pasta original sem criar branch ou worktree, para não complicar uma tarefa simples.
29. Como desenvolvedor, quero criar uma worktree escolhendo branch, base e destino, para executar outra tarefa sem trocar a branch da pasta original.
30. Como desenvolvedor, quero listar e abrir worktrees criadas também pelo terminal ou por outra ferramenta, para não manter um segundo cadastro de worktrees na IDE.
31. Como desenvolvedor com dois agentes, quero poder alterar o mesmo arquivo em duas worktrees e fazer commit em apenas uma, para manter independentes os arquivos e o índice da outra.
32. Como responsável pelo repositório, quero que branches ocupadas e destinos incompatíveis sejam recusados, para que a criação de uma worktree não sobrescreva trabalho existente.
33. Como responsável pelo repositório, quero remover apenas uma worktree secundária limpa e inativa, após confirmar seu destino, para liberar espaço sem apagar a branch nem encerrar outra sessão por engano.
34. Como usuário frequente, quero uma janela pronta para receber entrada rapidamente e com baixo consumo em repouso, para poder manter a IDE disponível durante o dia.
35. Como desenvolvedor com várias sessões, quero digitar e trocar de aba sem atraso perceptível durante saída contínua e revisão de um diff grande, para não precisar parar os outros agentes.

## Implementation Decisions

- **Stack e critério de continuidade.** Começar com Rust e GPUI, sem WebView na interface principal. Fixar versões compatíveis do framework, componentes e dependências. A primeira entrega técnica é uma janela com terminal real, antes do cadastro de projetos ou do painel Git. Só prosseguir com essa integração após operar as três CLIs no Windows. Se houver incompatibilidade impeditiva demonstrada, registrar o caso e avaliar Tauri com xterm.js contra os mesmos critérios. Não desenvolver dois front-ends em paralelo; Electron não é alternativa.
- **Terminal.** Usar `portable-pty` sobre ConPTY para iniciar, redimensionar e encerrar o processo interativo; usar `alacritty_terminal` para interpretar sequências de terminal e manter a grade de células. O GPUI apresenta a grade e encaminha entrada, foco e seleção. Não implementar um interpretador ANSI próprio nem substituir a pseudoconsole por um painel de logs. Preferir `pwsh.exe`, recorrer a `powershell.exe` somente se o primeiro estiver ausente e explicar se nenhum estiver disponível.
- **Lançamento.** Cada nova sessão recebe seu próprio processo, pseudoconsole e diretório inicial. Usar o executável configurado explicitamente para o agente ou localizar seu comando no ambiente do usuário. Respeitar os lançadores e políticas de execução do Windows. Passar diretório e argumentos como dados; não construir uma linha de shell interpolando o nome do projeto nem digitar um comando para mudar de pasta após a abertura. Uma pasta inexistente ou ferramenta ausente produz erro localizado, nunca lançamento silencioso em outra pasta.
- **Limite de responsabilidades dos agentes.** A IDE hospeda as interfaces interativas originais de Codex, Claude Code e Oh My Pi. Não instala ferramentas automaticamente, não copia credenciais, não substitui o login nem responde a confirmações por conta do usuário. O estado exibido descreve o processo (iniciando, em execução, encerrado com código quando disponível ou falha ao iniciar), não inferências sobre o que o modelo está pensando.
- **Projetos e sessões.** Persistir em arquivo local de preferências, fora dos projetos, o cadastro das pastas e as escolhas do usuário, incluindo executáveis configurados. Não duplicar conteúdo dos projetos, índice Git, histórico de conversa ou saída do terminal nesse cadastro. Trocar de aba conserva o processo; fechar uma sessão ativa exige confirmação. Sair da aplicação identifica as sessões afetadas e permite cancelar ou encerrá-las. Reabrir a IDE restaura o cadastro, não os processos.
- **Contexto ativo.** Exibir a pasta do contexto e a branch quando houver. A descoberta da raiz Git não muda o diretório de lançamento de uma sessão iniciada em subpasta. O painel Git opera sobre a worktree inteira, inclusive seu índice completo, e identifica esse escopo. Navegar para outro diretório dentro do PowerShell não redireciona silenciosamente as ações do painel. Atualizações assíncronas de um contexto antigo não podem substituir os dados do contexto selecionado.
- **Git e diffs.** Usar o Git instalado como autoridade para status, índice, patches, commits e worktrees; usar formatos estáveis para máquina ao listar status e worktrees. Se o Git estiver ausente ou a pasta não fizer parte de um repositório, explicar a indisponibilidade no painel sem bloquear os lançadores. O Git produz o patch do arquivo e da comparação selecionados; o componente `Diff` do GPUI Kit o apresenta. Separar arquivo de trabalho versus índice e índice versus último commit. Identificar arquivos novos, renomeados e binários; não inventar um patch textual quando ele não existe.
- **Preparação e commit.** Preparar e retirar do índice por arquivo, sem alterar o arquivo de trabalho ao retirar. Fazer commit com mensagem fornecida pelo usuário e com o índice da worktree ativa, sem preparar tudo implicitamente. Respeitar identidade, hooks e assinatura do Git. Atualizar o painel após as operações e ao voltar a um contexto alterado externamente. Em falha, expor a causa do Git e não anunciar sucesso.
- **Worktrees.** Abrir a pasta original por padrão. Para criar um checkout separado, mostrar a branch, a base de uma branch nova e a pasta de destino antes da criação; sugerir uma pasta irmã. Permitir uma branch local existente disponível sem redefinir sua base. Listar worktrees a partir do Git, inclusive as criadas externamente. Não forçar operações. Recusar remoção da principal, de uma bloqueada pelo Git, com sessão ativa na IDE ou com alterações preparadas, não preparadas ou arquivos não rastreados reportados pelo Git. Antes de remover uma secundária limpa, mostrar a branch e a pasta que será excluída; manter a branch. Worktrees isolam arquivos e índices, não são sandboxes de segurança.
- **Responsividade.** Executar leitura de terminais e operações Git fora da thread gráfica; consumir a saída de sessões ocultas sem redesenhá-las. Limitar o histórico de rolagem por sessão. Buscar patches sob demanda, apresentar apenas a parte visível e não recalcular um diff a cada tecla. A latência do modelo e o custo dos processos dos agentes não substituem a medição do custo da IDE.

## Testing Decisions

- **Uma única entrada de teste do produto, confirmada pelo usuário: a janela do Phoenix no Windows.** Exercitar cadastro, lançamento, terminal, ciclo de vida, revisão, commit e worktrees pelas mesmas ações disponíveis a quem usa o aplicativo. PowerShell, Git e contadores do sistema operacional servem para preparar cenários e conferir efeitos de forma independente; não são segundas entradas para comandar o Phoenix. Não criar uma API de testes sem janela nem aprovar um fluxo apenas porque um método foi chamado. O repositório ainda não possui aplicação, suíte de testes ou fronteira de integração anterior para reutilizar.
- **Projetos e recuperação.** Usar pastas temporárias com espaços, acento e `&`, uma subpasta de repositório e uma pasta sem Git. Conferir o diretório inicial com `Get-Location`. Reabrir a aplicação e verificar cadastro e preferências, sem sessões relançadas. Exercitar pasta removida, executável configurado fora do `PATH`, uma CLI ausente e Git indisponível; as ações independentes permanecem utilizáveis.
- **Terminal e agentes reais.** Testar PowerShell 7 e o caminho alternativo de Windows PowerShell em ambientes controlados. Fazer um teste interativo no executável Windows com cada CLI real: iniciar na pasta selecionada, operar menus e prompts, digitar com teclado brasileiro, colar várias linhas, redimensionar a janela e sair. Conferir cópia e rolagem com saída conhecida; no PowerShell, interromper um comando em primeiro plano com Ctrl+C sem interromper outra aba. Uma verificação de versão ou captura de saída não comprova compatibilidade de terminal. Os testes repetíveis não dependem de respostas de modelos nem de chamadas pagas; login necessário ao teste real segue o fluxo normal da CLI.
- **Concorrência e encerramento.** Em duas sessões, emitir marcadores distintos, alternar foco durante a saída e conferir conteúdo e destino da próxima entrada. Cancelar um fechamento e confirmar que o processo continua utilizável; depois confirmar o encerramento e observar a saída do processo. Encerrar uma sessão não deve afetar a outra. Verificar saída normal, código não zero e falha ao iniciar pela indicação visível na janela.
- **Revisão e commit.** Em repositório descartável, preparar uma versão de um arquivo e editar o mesmo arquivo novamente. Comparar cada visão do painel com a comparação correspondente do Git; após o commit pela janela, ler o conteúdo efetivamente registrado e conferir que a edição posterior continua no arquivo de trabalho. Cobrir arquivo novo, remoção, renomeação, binário, retirada do índice, alteração externa durante a revisão e hook que recusa o commit. A recusa deve estar visível e nenhum novo commit deve ser anunciado ou criado.
- **Ciclo completo em duas worktrees.** Criar uma pela janela e outra externamente. Abrir Codex em uma e Claude Code na outra, modificar o mesmo caminho relativo com conteúdos diferentes e fazer commit pela janela em somente uma delas. Verificar com o Git a branch, o conteúdo registrado e o índice de ambas. Trocar rapidamente entre os contextos durante a leitura de um diff não pode exibir nem aplicar a ação no anterior. Exercitar criação com branch ocupada, destino incompatível, cancelamento de remoção, bloqueios de remoção e remoção confirmada de uma secundária limpa com a branch preservada.
- **Desempenho.** Medir o executável de distribuição na mesma máquina Windows de referência, registrando build, CPU, GPU, RAM, armazenamento e frequência da tela. Para as interações, manter quatro terminais locais: eco na sessão observada, saída contínua reproduzível nas demais e um diff de 20 mil linhas aberto. Fixar o volume e a taxa de saída entre medições. Cronometrar até a mudança visível, não até o retorno da ação de entrada. Registrar o percentil 95 de várias amostras de cada latência e medir separadamente a árvore completa de processos, para distinguir o custo da IDE do custo de shells e agentes.

| Medida | Condição de aceite |
| --- | --- |
| Processo novo até a janela aceitar entrada, com cache do sistema aquecido e sem lançar agentes | p95 ≤ 1 s |
| Tecla até o eco local aparecer no terminal, sob a carga definida | p95 ≤ 50 ms |
| Solicitação de troca de aba até o conteúdo da sessão correta aparecer, sob a mesma carga | p95 ≤ 100 ms |
| Memória privada dos processos próprios da IDE em repouso, uma janela e nenhum shell ou agente iniciado | ≤ 150 MiB; usar o contador de bytes privados do Windows |

## Out of Scope

- Editor de código completo, LSP, chat próprio via API, gestão de contas de provedores ou coordenador que distribui tarefas automaticamente.
- SSH, execução remota, aplicativo móvel, integrações com issues ou pull requests e operações de publicação remota. O alvo desta entrega é Windows 11 x64; não há requisito de WSL.
- Daemon para manter sessões vivas após fechar a IDE, reprodução de conversas ou restauração automática de processos. Histórico mantido pelas próprias CLIs não é responsabilidade do Phoenix.
- Preparação interativa por trecho, resolução visual de conflitos, remoção forçada de worktrees e exclusão automática de branches. O terminal continua disponível para comandos Git fora do painel.

## Further Notes

- Ordem de entrega: comprovar o terminal com as três CLIs reais; entregar cadastro e sessões; integrar revisão e commit; completar o ciclo entre worktrees; medir o produto integrado em distribuição. As metas acima são critérios de aceite, não resultados já medidos nem alegações de superioridade sobre outro produto.
- Referências de produto: [Orca](https://orca.dev/) e [AOP](https://getaop.com/). Referências técnicas: [GPUI](https://github.com/zed-industries/zed/blob/main/crates/gpui/README.md), [ConPTY](https://learn.microsoft.com/en-us/windows/console/pseudoconsoles), [portable-pty](https://docs.rs/portable-pty/latest/portable_pty/), [Alacritty Terminal](https://docs.rs/alacritty_terminal/latest/alacritty_terminal/), [Diff do GPUI Kit](https://gpui-kit.com/component/diff) e [worktrees do Git](https://git-scm.com/docs/git-worktree).
