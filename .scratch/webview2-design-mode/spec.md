# Navegador WebView2 com seleção de elementos para o chat

Status: ready-for-agent

## Problem Statement

Ao pedir uma alteração visual ao agente, quem desenvolve no Phoenix precisa identificar fora da conversa qual elemento quer mudar. Dizer «o botão à direita» é ambíguo; copiar HTML e estilos à mão interrompe o trabalho e pode compartilhar dados desnecessários. O usuário quer navegar dentro da IDE no Windows sem instalar outra cópia do motor Chromium junto com o Phoenix.

## Solution

Abrir o preview HTTP(S) do projeto em um painel ao lado do chat. Ao ativar **Selecionar elemento** e clicar em **Salvar**, o usuário vê no rascunho uma referência como **button “Salvar” · /checkout**, sem submeter o formulário. Pode revisar o contexto, acrescentar «alinhe este botão com o campo acima» e só então enviar. O painel usa o WebView2 Evergreen Runtime compartilhado do Windows; o resto da IDE não depende dele.

## User Stories

1. Como desenvolvedor, quero abrir o preview ao lado da conversa, para que eu possa ver a página enquanto escrevo.
2. Como desenvolvedor, quero informar um endereço HTTP ou HTTPS, inclusive localhost com porta, para que eu possa inspecionar meu servidor em execução.
3. Como desenvolvedor, quero voltar, avançar e recarregar vendo o endereço final, para que eu saiba exatamente qual página estou inspecionando.
4. Como desenvolvedor, quero distinguir endereço inválido de servidor indisponível, para que eu saiba se preciso corrigir a URL ou reiniciar o servidor.
5. Como usuário de worktrees, quero retomar a página de cada projeto sem herdar o histórico do vizinho, para que eu não revise a versão errada.
6. Como usuário do Windows, quero redimensionar e mover a janela entre monitores, para que eu continue clicando no elemento que vejo.
7. Como usuário da IDE, quero que menus e modais tenham precedência sobre o navegador, para que minha interação não alcance a página por trás.
8. Como desenvolvedor, quero usar links e formulários normalmente fora da seleção, para que o painel também sirva para testar a aplicação.
9. Como desenvolvedor, quero destacar o alvo sob o ponteiro e selecioná-lo sem ativá-lo, para que eu possa indicar controles que navegam ou submetem dados.
10. Como desenvolvedor, quero cancelar a seleção com Esc, para que um gesto incompleto não altere a conversa.
11. Como desenvolvedor, quero receber uma indicação quando o conteúdo interno não puder ser inspecionado, para que eu não envie um alvo diferente do pretendido.
12. Como autor da mensagem, quero consultar o nome, a página, o seletor, a estrutura e os estilos capturados, para que eu possa avaliar a utilidade do contexto antes de enviá-lo.
13. Como autor da mensagem, quero ver apenas dados delimitados, sem credenciais da URL nem valores de formulário, para que inspecionar um controle não exponha o que digitei.
14. Como autor da mensagem, quero que a referência permaneça igual após uma navegação, para que o contexto enviado corresponda ao que revisei.
15. Como usuário de vários chats, quero anexar somente ao rascunho de destino, para que uma troca de aba não direcione conteúdo a outra conversa.
16. Como usuário sem chat ativo, quero orientação para abrir ou escolher o destino, para que o Phoenix não inicie um agente ou escreva em um terminal sem meu pedido.
17. Como autor da mensagem, quero voltar a digitar no ponto da inserção, para que eu possa explicar o que deve mudar sem recorrer à área de transferência.
18. Como autor da mensagem, quero combinar texto, seleções e imagens e remover, desfazer ou refazer referências, para que a mensagem entregue reflita meu rascunho final.
19. Como autor da mensagem, quero que nada chegue ao agente antes de Enviar, para que eu possa revisar ou descartar uma seleção com segurança.
20. Como usuário de Codex, Claude, Omp ou OpenCode, quero enviar contexto de elemento como texto, para que a funcionalidade não dependa de suporte a imagens.
21. Como usuário do Windows, quero aproveitar o runtime instalado, para que o pacote do Phoenix não duplique o motor do navegador.
22. Como usuário sem runtime, quero poder recusar a instalação ou trabalhar offline, para que eu continue usando chat, terminal e editor.
23. Como usuário que instalou o runtime posteriormente, quero tentar abrir o painel novamente, para que eu não precise reinstalar o Phoenix.
24. Como usuário da IDE, quero fechar o navegador e continuar trabalhando, para que nenhuma superfície oculta capture teclado ou mouse.

## Implementation Decisions

- O navegador é um painel lateral sob demanda, não uma aba que substitui o chat. Usar WebView2 Evergreen no Windows. Começar pelo controlador nativo associado à janela GPUI; avaliar o controlador de composição somente se foco, entrada ou sobreposição não passarem no primeiro marco.
- Manter página e histórico independentes por projeto/worktree na sessão. Usar dados de navegação próprios do Phoenix, sem importar o perfil pessoal do Edge. Não iniciar o servidor do usuário. Restringir navegações a HTTP(S), inclusive links e redirecionamentos; bloquear pop-ups, downloads, esquemas privilegiados ou externos e solicitações de permissões como câmera e microfone.
- Armar a seleção somente por ação na IDE e vinculá-la ao painel, documento atual e chat do mesmo projeto. Consumir o gesto de seleção antes que ative o alvo; encerrar ao capturar, cancelar, navegar, fechar ou perder o destino. Fora desse modo, não interceptar a interação normal. Distinguir alvo interno não suportado de captura bem-sucedida.
- Capturar uma fotografia textual do elemento no documento principal. Incluir origem e caminho sem credenciais, query ou fragmento; tag, papel e nome acessível ou texto curto; seletor CSS único no momento da captura; trecho de HTML reconstruído por lista de permissões; e estilos computados limitados a dimensões, espaçamento, alinhamento, tipografia e cores. Não copiar a subárvore, scripts, manipuladores, valores digitados ou conteúdo editável. Aplicar as exclusões a todos os campos derivados, não só ao HTML. Limitar a representação final a 8 KiB UTF-8 por seleção, incluindo indicação de truncamento. Não prometer que o seletor continuará válido após mudanças no DOM.
- O host valida esquema, limites, origem, documento e seleção armada. Conteúdo web é dado não confiável: não expor comandos de chat, terminal ou sistema de arquivos à página. Não confiar na origem ou no destino declarados pelo conteúdo. Ignorar respostas espontâneas, duplicadas ou obsoletas.
- Reutilizar a edição de referências do compositor, mantendo uma captura imutável por referência. Inserir na posição de edição e devolver o foco ao chat. A prévia detalhada mostra o mesmo texto que será enviado. Somente o envio explícito converte referências presentes no rascunho em blocos textuais identificados como contexto da página, preservando a ordem relativa com texto e imagens. Não condicionar a seleção ao suporte a imagens. Sem chat de destino, orientar; não redirecionar nem usar o terminal como alternativa.
- Detectar o runtime no instalador e ao abrir o painel. Oferecer o mecanismo oficial de instalação da Microsoft sem elevar os requisitos da IDE nem iniciar download silencioso na abertura. Permitir continuar sem o componente e tentar novamente após instalá-lo. Não distribuir runtime de versão fixa nem motor próprio.

## Testing Decisions

- Fronteiras confirmadas: teste principal pela janela real do Phoenix no Windows até a mensagem recebida por um agente de teste local; contratos de transporte para os quatro agentes; distribuição verificada separadamente pelo instalador real. Não exigir repetir toda a automação de janela por agente. Não usar credenciais reais nem exigir que um modelo gere um patch correto.
- Reutilizar como precedentes os testes de janela do chat e das abas de projeto, a composição de texto e imagens e as fixtures de protocolo. Verificar resultados observáveis, não estrutura de classes, contagem de callbacks ou chamadas internas. Uma janela de demonstração separada não comprova integração com GPUI.
- Servir página local determinística com formulário, contador de ativação, senha, query com marcador sensível, elementos repetidos, conteúdo extenso e área rolável. Verificar alvo sob o ponteiro, seletor que resolve para aquele alvo, clique normal fora do modo, ausência de ativação dentro dele, cancelamento, sanitização, limite e truncamento. Testar navegação e mensagem não solicitada durante e fora da seleção. Nenhuma delas deve gerar anexo obsoleto ou envio.
- Pelo compositor, misturar texto, duas seleções e imagem; remover, desfazer e refazer. Comparar conteúdo e ordem recebidos com as referências vivas; verificar que a captura não muda ao navegar, que não há mensagem antes de Enviar e que a área de transferência permanece intocada. Testar dois chats e dois projetos, incluindo mudança e fechamento do destino antes da conclusão.
- Pelo instalador, usar ambientes Windows descartáveis com runtime presente e ausente. Cobrir instalação aceita, recusada e offline, recuperação posterior e execução sem passar pelo instalador. Conferir o conteúdo do pacote de release, não apenas o funcionamento em uma máquina de desenvolvimento.

## Out of Scope

Controle autônomo da página pelo agente; execução arbitrária de JavaScript pelo chat; screenshots automáticos; edição visual; localização automática de componente React ou arquivo-fonte; inspeção interna de iframes ou shadow roots fechados; criação do servidor do projeto; entrega de seleções a terminais; extensões, sincronização de perfil e outros recursos de navegador geral; suporte a outros sistemas operacionais ou distribuição de Chromium próprio.

## Further Notes

### Marcos de entrega e aceite

1. **Integração nativa.** Na janela real, redimensionar, maximizar, restaurar e mover entre escalas de DPI sem deslocamento entre desenho e clique. Menus e modais não ficam cobertos nem deixam cliques atravessar. Alternar foco entre página e chat; fechar e reabrir sem superfície invisível. Sem runtime, somente o painel fica indisponível. Não avançar antes deste aceite.
2. **Navegador de projeto.** Abrir dois servidores em portas diferentes e manter históricos separados ao alternar de projeto. Exercitar endereço inválido, navegação permitida e bloqueada e voltar/avançar. Parar um servidor, reiniciá-lo e recuperar a página com Recarregar sem reiniciar a IDE.
3. **Seleção revisável.** Inspecionar um controle após rolagem sem ativá-lo, revisar a captura e seus limites, cancelar sem efeito e rejeitar captura atrasada ou espontânea. A prévia pode ser validada antes de conectar o envio ao chat.
4. **Entrega ao chat.** Comprovar o percurso do clique até o rascunho correto e deste até o agente, preservando conteúdo, ordem, foco e autorização de envio. Validar os formatos dos quatro agentes sem alterar os protocolos externos.
5. **Distribuição.** Exercitar instalação, ausência e recuperação do Evergreen conforme a matriz acima; entregar sem motor próprio e sem regressão para quem não usa o navegador.

### Critério final de aceite

No Phoenix **instalado**, abrir um checkout local ao lado do chat e selecionar **Salvar** sem disparar o formulário. Conferir página, identidade, seletor, estrutura e estilos no rascunho; acrescentar uma instrução e observar que o agente ainda não recebeu mensagem. Enviar e comparar o contexto recebido com a prévia, sem senha nem token da URL. Repetir em outro projeto e chat sem cruzar página, histórico, referência ou destino; fechar o painel e continuar digitando na IDE. O fluxo integrado e os cinco marcos precisam passar: apenas abrir uma página ou apenas produzir um prompt não conclui o escopo.
