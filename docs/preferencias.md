# Preferências

- **Preferências** (ou `Ctrl+,`) abre uma página no painel central, dividida nas abas **Geral**, **Agentes**, **Terminal** e **Aparência**. A página volta à última aba usada enquanto o Phoenix estiver aberto, e cada aba guarda a própria rolagem.
- **Geral**
  - **Interface dos agentes**: **Terminal** é o padrão. **Chat** abre novas sessões do Codex, Claude Code, Oh My Pi e OpenCode com uma conversa nativa na pasta do projeto. A escolha é global, não converte abas abertas nem afeta o PowerShell.
  - **Atualizações**: a versão instalada e **Verificar agora**. Veja [Atualizações](atualizacoes.md).
  - **Worktrees**: a pasta das novas worktrees (`%USERPROFILE%\phoenix` por padrão).
- **Agentes**
  - **Agentes e ferramentas**: cada linha reúne o ícone, o caminho do executável e, para os agentes, a opção **Acesso completo**. Use a pasta para escolher um executável e **Usar PATH** para voltar à busca automática. Para PowerShell, **Automático** volta a respeitar a família escolhida.
    O acesso completo vem desligado e vale para novas sessões do agente em todos os projetos. No OpenCode, aplica-se apenas ao terminal. Quando ativado, o agente pode executar comandos e acessar arquivos e rede com as permissões da sua conta. Trocar o acesso pelo chat abre uma nova conversa; para revogá-lo em um processo já aberto, encerre a aba.
  - **Limites de uso**: **Consultar limites do Claude** e **Consultar limites do Codex** vêm ligadas. O Claude é consultado em `api.anthropic.com` com o login do Claude Code ou, quando ele vence, com o login da Anthropic do Oh My Pi; o Codex, pelo próprio Codex CLI com o login do ChatGPT. Desligar um provedor tira o chip e a linha dele, interrompe as consultas e apaga o que estava guardado; ligar de novo consulta na hora. Com os dois desligados, o botão **Limites** some do rodapé.
- **Terminal**
  - **PowerShell**: ao abrir esta aba, o Phoenix procura o PowerShell 7 e o Windows PowerShell 5.1 e mostra a versão e o caminho de cada um. A escolha é pela família e o executável é procurado a cada nova aba de terminal, então atualizar de 7.5 para 7.6 não exige nada. Sem o 7 instalado, um alerta oferece o download e o comando `winget`; sem escolha, o Phoenix usa o 7 quando existe. Se a família escolhida sumir, a aba abre com a outra e avisa.
  - **Histórico do terminal**: quantas linhas cada terminal guarda para rolar de volta: 1.000, 5.000, 10.000 (padrão) ou 20.000.
- **Aparência**
  - **Tema**: escolha entre seis paletas para a janela, os painéis e o terminal. **Grafite** é o padrão.
  - **Ícones de arquivos e pastas**: **Por tipo** (padrão) ou **Clássico**. Veja [Arquivos e Git](arquivos-e-git.md).
  - **Cor primária**: escolha uma amostra, ajuste a cor ou digite um hexadecimal e clique em **Aplicar cor**. A escolha vale para todos os temas e fica salva ao reabrir. **Restaurar original** recupera o destaque do tema atual (roxo no Phoenix Escuro e no Phoenix Claro).
    Em **Texto dos botões primários**, escolha uma cor e clique em **Aplicar ao texto**. Isso muda apenas o texto e os ícones desses botões. **Usar automático** recupera o contraste padrão sem mudar a cor de fundo.
  - **Fonte do app**: **Inter** (padrão) e **JetBrains Mono** acompanham o Phoenix. Também é possível escolher uma família instalada no sistema. A escolha vale para a interface e o código, inclusive em arquivos já abertos; só o terminal mantém a fonte fixa para preservar a grade.

  As preferências ficam em `%LOCALAPPDATA%\Phoenix IDE\projects.json`. Uma build executada de dentro do checkout que a compilou (`make run`, `make dev`) usa um perfil próprio em `%LOCALAPPDATA%\Phoenix IDE\builds\<checkout>-<pasta da build>-<hash>\projects.json`, então seus projetos não se misturam com os do Phoenix instalado nem com os de outras builds; **Abrir pasta**, no topo das Preferências, abre no Explorador a pasta do perfil em uso. Várias instâncias podem usar o mesmo perfil ao mesmo tempo: cada uma salva só o que mudou, sem desfazer as mudanças das outras, e uma permissão de acesso total revogada em uma instância não é restaurada por outra. Reabrir o Phoenix não relança processos.
