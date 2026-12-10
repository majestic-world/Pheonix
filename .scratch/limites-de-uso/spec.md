# Limites de uso das assinaturas dos agentes

Status: ready-for-agent

## Problem Statement

Quem usa o Claude Code e o Codex por assinatura no Phoenix só descobre que atingiu o limite do plano quando o agente para no meio de um turno. Para saber quanto ainda resta e quando a janela renova, a pessoa precisa sair da IDE, abrir o `/usage` ou `/status` em um terminal ou consultar o site do provedor. Com vários agentes rodando em paralelo em worktrees diferentes, o consumo sobe rápido e a interrupção chega sem aviso, atrapalhando o planejamento do trabalho (por exemplo, decidir se ainda vale iniciar uma tarefa longa ou se é melhor trocar de agente).

## Solution

O Phoenix mostra no rodapé, ao lado de **Recursos**, um indicador **Limites** com um chip por provedor (Claude e Codex) e o percentual da janela mais apertada de cada um, por exemplo **Claude 72% · Codex 31%**. O chip muda de cor a partir de 80% e de 95%, como o anel de contexto do chat.

Clicar no indicador abre o painel **Limites de uso**: uma linha por provedor com o plano, uma barra por janela (5 horas, Semanal, Semanal por modelo), o percentual usado e quando cada janela renova ("renova em 1 h 40 min"). Quando não há dados, a linha explica o motivo: carregando, não conectado, indisponível ou erro. O painel informa há quanto tempo os dados foram atualizados e oferece **Atualizar**.

Os números vêm do próprio provedor, usando o login que o CLI de cada agente já possui: o Phoenix não pede senha nem chave. Com um chat do Codex aberto, o painel acompanha o consumo enquanto o agente trabalha, sem novas consultas. Em **Preferências → Limites de uso**, cada provedor pode ser desligado, o que interrompe as consultas dele.

## User Stories

1. Como usuário de assinatura do Claude, quero ver no rodapé quanto já usei do limite, para que eu saiba se posso começar uma tarefa longa.
2. Como usuário de assinatura do Codex, quero ver no rodapé quanto já usei do limite, para que eu saiba se posso começar uma tarefa longa.
3. Como usuário dos dois agentes, quero ver os dois provedores lado a lado, para que eu escolha o agente com mais folga.
4. Como usuário, quero que o chip mostre a janela mais apertada de cada provedor, para que eu enxergue o risco real em um relance.
5. Como usuário, quero que o chip mude de cor a partir de 80% e de 95%, para que eu perceba a proximidade do limite sem ler números.
6. Como usuário, quero que as cores sigam as do anel de contexto do chat, para que eu não precise aprender uma convenção nova.
7. Como usuário, quero abrir um painel com o detalhe de cada provedor, para que eu veja todas as janelas e não só a mais apertada.
8. Como usuário do Claude, quero ver separadamente a janela de 5 horas e a semanal, para que eu entenda qual delas vai me bloquear.
9. Como usuário do Claude, quero ver os limites semanais por modelo quando o plano os tiver, para que eu saiba se um modelo específico está esgotado.
10. Como usuário do Codex, quero ver as janelas identificadas corretamente pela duração, para que um plano só com limite semanal não apareça rotulado como 5 horas.
11. Como usuário, quero ver quando cada janela renova em tempo relativo ("renova em 2 h 14 min", "renova em 3 dias"), para que eu planeje quando voltar a usar o agente.
12. Como usuário, quero ver a data e a hora exatas da renovação ao passar o mouse, para que eu possa marcar um horário preciso.
13. Como usuário, quero ver o nome do plano (por exemplo Max ou Plus) quando o provedor o informar, para que eu confirme qual conta está sendo medida.
14. Como usuário, quero que as linhas do painel fiquem ordenadas pela janela mais apertada, para que o provedor mais próximo do limite apareça primeiro.
15. Como usuário, quero ver há quanto tempo os dados foram atualizados, para que eu saiba se posso confiar neles.
16. Como usuário, quero um botão **Atualizar** no painel, para que eu consulte o valor atual depois de um uso intenso.
17. Como usuário, quero ver uma contagem regressiva quando a atualização manual ainda não for permitida, para que eu entenda por que o botão está indisponível.
18. Como usuário, quero fechar o painel com `Esc` ou clicando fora, para que ele se comporte como o painel **Recursos**.
19. Como usuário sem login no Claude Code, quero ver **Não conectado** na linha do Claude, para que eu saiba que preciso entrar pelo CLI.
20. Como usuário com o login do Claude vencido, quero uma orientação para abrir o Claude Code e renovar o login, para que eu resolva sem adivinhar.
21. Como usuário do Codex sem login, quero ver **Não conectado**, para que eu saiba que preciso entrar pelo CLI.
22. Como usuário do Codex com chave de API, quero ver que essa forma de login não informa limites, para que eu não espere números que nunca virão.
23. Como usuário sem o CLI de um agente instalado, quero ver o provedor como indisponível, para que o restante do painel continue útil.
24. Como usuário, quero que um erro de um provedor não afete o outro, para que eu continue vendo os dados disponíveis.
25. Como usuário, quero que o Phoenix respeite o tempo de espera pedido pelo provedor depois de excesso de consultas, para que minha conta não seja penalizada.
26. Como usuário, quero ver na linha com erro quando será a próxima tentativa, para que eu saiba quando os dados voltam.
27. Como usuário com um chat do Codex aberto, quero que o painel acompanhe o consumo durante os turnos sem eu clicar em **Atualizar**, para que eu veja o efeito do trabalho em andamento.
28. Como usuário com vários chats do Codex abertos, quero um único valor por provedor, para que chats diferentes não mostrem números conflitantes.
29. Como usuário, quero que o Phoenix não consulte os provedores enquanto a janela está em segundo plano, para que ele não gaste rede nem cota de consultas à toa.
30. Como usuário, quero que os dados se atualizem ao voltar para o Phoenix depois de um tempo, para que eu não veja números velhos.
31. Como usuário, quero que o Phoenix consulte os limites logo ao abrir, para que o rodapé já mostre dados no início do trabalho.
32. Como usuário preocupado com privacidade, quero desligar a consulta de cada provedor em Preferências, para que o Phoenix não leia meu login nem fale com o provedor sem minha vontade.
33. Como usuário, quero que desligar um provedor remova o chip e a linha dele, para que a interface reflita minha escolha.
34. Como usuário, quero que desligar um provedor descarte os dados já guardados dele, para que nada antigo continue aparecendo.
35. Como usuário, quero que a escolha de ligar ou desligar seja mantida ao reabrir o Phoenix, para que eu não precise repeti-la.
36. Como usuário com os dois provedores desligados, quero que o indicador suma do rodapé, para que ele não ocupe espaço sem utilidade.
37. Como usuário preocupado com segurança, quero que meu token do Claude nunca apareça em logs, mensagens de erro ou no perfil salvo do Phoenix, para que ele não vaze.
38. Como usuário preocupado com segurança, quero que o token do Claude seja enviado só ao endereço oficial da Anthropic, por HTTPS e sem redirecionamentos, para que ele não chegue a terceiros.
39. Como usuário, quero que o Phoenix nunca renove meu login por conta própria, para que ele não interfira na sessão do Claude Code.
40. Como usuário que define `CLAUDE_CONFIG_DIR` ou `CODEX_HOME`, quero que o Phoenix use as mesmas pastas que os agentes usam, para que a conta medida seja a mesma do chat.
41. Como usuário do Codex instalado via npm no Windows, quero que a consulta funcione como o chat funciona, para que o tipo de instalação não importe.
42. Como usuário, quero ver um aviso de que os números vêm do provedor e podem divergir do site, para que eu saiba qual é a fonte oficial.
43. Como usuário, quero que a Preferência explique que o Claude é consultado com o login do Claude Code em `api.anthropic.com`, para que eu decida com informação.
44. Como usuário, quero que o rodapé mostre "—" em um provedor ligado ainda sem dados, para que eu saiba que ele existe mas ainda não foi medido.
45. Como usuário, quero que percentuais apareçam como inteiros entre 0 e 100, para que valores estranhos do provedor não quebrem a leitura.
46. Como usuário, quero textos de tempo em português com singular e plural corretos ("1 dia", "3 dias"), para que a leitura seja natural.
47. Como usuário, quero que consultar limites não atrase a interface, para que o rodapé e os chats continuem responsivos.
48. Como usuário, quero que a consulta do Codex termine sozinha se o CLI não responder, para que nenhum processo fique pendurado.
49. Como leitor da documentação, quero encontrar a explicação dos limites junto à de **Recursos** e das Preferências, para que eu saiba como o recurso funciona.
50. Como leitor do changelog, quero ver a novidade descrita na versão correspondente, para que eu saiba quando ela chegou.

## Implementation Decisions

**Domínio e nomenclatura**

- Novo módulo de domínio chamado *quota* (limites de uso). O nome *usage* já pertence ao medidor de CPU e memória do painel Recursos e não deve ser reutilizado. Na interface, o termo é **Limites de uso**; no rodapé, **Limites**.
- Provedores suportados: Claude e Codex. A enumeração deve ser exaustiva para que um provedor novo force o tratamento em todo `match`.
- Tipo de janela: 5 horas, semanal, semanal por modelo (com o nome do modelo) e outra (com a duração em minutos).
- Cada janela tem o percentual usado (normalizado e limitado a 0–100 para exibição) e o instante de renovação opcional.
- Estado por provedor:
  - desligado;
  - carregando;
  - pronto, com plano opcional, janelas e instante da consulta;
  - não conectado, com dica opcional;
  - indisponível, com motivo;
  - falhou, com mensagem e instante opcional da próxima tentativa permitida.
- O retrato expõe a janela mais apertada (maior percentual), usada pelo chip e pela ordenação do painel.
- A formatação em pt-BR do tempo até a renovação, da data absoluta e do percentual fica no domínio, como funções puras, respeitando singular e plural pela quantidade.

**Fonte Codex**

- A consulta avulsa abre um `codex app-server` curto, resolvido com o mesmo binário, ambiente e Job object usados pelo chat (o que cobre `codex.cmd` de instalações via npm). Ela envia `initialize`, a notificação `initialized` e `account/rateLimits/read`, com prazo de 10 s, e encerra o processo.
- O transporte da consulta é abstraído sobre leitura e escrita de linhas, permitindo alimentar respostas nos testes.
- A resposta é mapeada a partir de `rateLimits.primary` e `rateLimits.secondary`. Esses campos são posições e não indicam tipo: a classificação usa `windowDurationMins` (300 é 5 horas, 10080 é semanal; outros valores viram "outra"). `usedPercent` é inteiro; `resetsAt` é em segundos Unix. Uma janela ausente é ignorada.
- Erro de autenticação (`-32600` ou equivalente) vira não conectado. Login por chave de API vira indisponível, com o motivo "Conta por chave de API não informa limites". Prazo esgotado ou falha de processo vira falhou. CLI ausente vira indisponível.
- Atualização ao vivo: o driver do chat do Codex passa a tratar `account/rateLimits/updated` e emite um novo evento de chat com os limites recebidos. A visão de chat encaminha o evento ao armazenamento global. A atualização é parcial: os campos presentes são **mesclados** ao último retrato, sem substituí-lo.

**Fonte Claude**

- Credencial: o arquivo `.credentials.json` em `CLAUDE_CONFIG_DIR`, ou na pasta `.claude` do perfil do usuário quando a variável não existir. Dele se lê o token OAuth de acesso, o vencimento e o tipo de assinatura (que vira o nome do plano).
- Sem arquivo ou sem OAuth, o provedor fica não conectado. Com o token vencido, fica não conectado com a dica "Abra o Claude Code para renovar o login". O Phoenix nunca renova o token.
- Requisição: `GET https://api.anthropic.com/api/oauth/usage` com `Authorization: Bearer`, `anthropic-beta: oauth-2025-04-20` e o `User-Agent` `claude-code/<versão>` adotado pelas implementações abertas.
  - Usa o mesmo cliente HTTP bloqueante da verificação de atualizações: só HTTPS, sem redirecionamentos, TLS nativo do Windows e prazo de 10 s, rodando no executor de fundo.
  - O corpo é limitado a 64 KiB.
- Resposta: `five_hour` e `seven_day` viram janelas de 5 horas e semanal; cada chave `seven_day_<modelo>` não nula vira semanal por modelo. `utilization` já é porcentagem (0–100), não fração. `resets_at` é ISO 8601.
- Status:
  - 401 vira não conectado;
  - 429 vira falhou, com a próxima tentativa tirada de `Retry-After` (ou 15 min sem o cabeçalho);
  - 404 vira indisponível;
  - outros códigos e falhas de rede viram falhou com mensagem em pt-BR.
- A interpretação (status, cabeçalhos e corpo para estado) fica separada da chamada de rede.
- Segurança: o token vive só em memória durante a requisição, nunca entra em log, mensagem de erro, evento ou perfil persistido, e só é enviado ao host acima.
- Complemento condicional: se o `stream-json` do Claude Code emitir um frame de limite (premissa: `rate_limit_event`), o driver do Claude o converte para o mesmo evento de limites. Confirmar no fio durante a implementação; se o frame não existir, nada mais muda.

**Armazenamento e agendamento**

- Um armazenamento de limites com a vida do aplicativo, ligado à visão raiz. Ele guarda o estado e o instante da última consulta de cada provedor e depende das fontes por uma interface de fonte por provedor, para aceitar fontes falsas.
- O agendamento é decidido por uma função pura que recebe provedor, estado, agora e janela ativa e devolve quando consultar:
  - consulta ao iniciar, assim que a janela estiver ativa;
  - depois, a cada 15 minutos enquanto a janela estiver ativa, e nunca com a janela inativa;
  - ao voltar o foco, consulta se a última tiver mais de 5 minutos;
  - o **Atualizar** manual respeita o intervalo mínimo de 5 minutos para o Claude e de 1 minuto para o Codex;
  - a próxima tentativa pedida pelo provedor sempre vence;
  - uma mesclagem ao vivo recente do Codex adia a consulta agendada dele.
- As consultas rodam no executor de fundo e o resultado é aplicado na thread de interface, no mesmo padrão da verificação de atualizações.
- Os eventos ao vivo de provedores desligados são ignorados.

**Interface**

- Rodapé: botão **Limites** ao lado de **Recursos**, com um chip por provedor ligado mostrando o percentual da janela mais apertada.
  - As cores seguem os limiares do anel de contexto: destaque abaixo de 80%, aviso a partir de 80% e crítico a partir de 95%.
  - Um provedor sem dados mostra "—".
  - Sem nenhum provedor ligado, o botão não aparece.
- Painel **Limites de uso**:
  - Comportamento modal igual ao de **Recursos**: fundo escurecido, `Esc` e clique fora fecham.
  - Cada linha tem ícone, nome, plano, uma barra por janela ("5 horas", "Semanal", "Semanal · <modelo>", ou a duração para "outra"), percentual, "renova em…" e a dica com data e hora absolutas.
  - Estados textuais: **Carregando…**, **Não conectado** (com dica), **Indisponível: <motivo>** e **Erro: <mensagem>** (com a próxima tentativa, quando houver).
  - As linhas vêm ordenadas pela janela mais apertada.
  - O cabeçalho mostra "Atualizado há N min" e o botão **Atualizar**, com contagem regressiva enquanto bloqueado.
  - Uma nota diz que os números vêm dos provedores e podem divergir do site.
- Preferências: card **Limites de uso** com **Consultar limites do Claude** e **Consultar limites do Codex**, ambas ligadas por padrão.
  - O texto informa que o Claude é consultado com o login do Claude Code em `api.anthropic.com`.
  - Desligar cancela o agendamento, descarta o retrato do provedor e ignora seus eventos ao vivo.

**Perfil persistido**

- As preferências ganham dois campos booleanos (Claude e Codex), com padrão ligado e com o atributo serde que preenche o padrão em perfis antigos.
- Os campos entram na mesclagem exaustiva entre instâncias.
- Nenhum dado de limite nem credencial é persistido.

**Documentação**

- Explicar o recurso junto ao de **Recursos** em *Projetos, terminal e abas* e a opção em *Preferências*.
- Registrar no `CHANGELOG.md`, sob o cabeçalho da versão do pacote (`0.11`), em pt-BR.

## Testing Decisions

- Bons testes observam comportamento externo: o estado exibido por provedor, quando o armazenamento decide consultar e quais eventos o driver emite. Não testam estrutura interna, campos privados nem textos de código.
- **Seam A, armazenamento de limites** (principal): exercitado com fontes falsas por provedor e relógio injetado. Cobre:
  - consulta no início, periodicidade de 15 min, retorno de foco após 5 min e silêncio com a janela inativa;
  - intervalo mínimo do **Atualizar** por provedor;
  - respeito à próxima tentativa pedida pelo provedor;
  - mesclagem parcial do Codex sem apagar campos ausentes, e adiamento da consulta agendada após a mesclagem;
  - isolamento de falhas entre provedores;
  - provedor desligado descartando o retrato e ignorando eventos;
  - escolha da janela mais apertada e ordenação.
- **Seam B, drivers de chat** (existente): frames JSON alimentados pelo harness de fio de teste dos drivers. Cobre `account/rateLimits/updated` virando o evento de limites, com atualização parcial, e o frame de limite do Claude se a premissa se confirmar. Precedente: os testes atuais dos drivers do Codex e do Claude, que alimentam frames `json!` e conferem os eventos emitidos.
- **Seam C, bordas das fontes** (puro, sem rede nem processo real):
  - **Claude:** status, cabeçalhos e corpo para estado, incluindo `utilization` como porcentagem, janelas nulas, janelas por modelo, 401, 404, 429 com e sem `Retry-After`, e corpo grande demais.
  - **Credenciais:** arquivo ausente, sem OAuth, token vencido e `CLAUDE_CONFIG_DIR` definido. Precedente: os testes do verificador de atualizações, com pasta temporária e sem rede.
  - **Codex:** linhas do app-server para estado via transporte falso, incluindo resposta normal, plano só semanal em `primary`, duração desconhecida, `-32600`, conta por chave de API e prazo esgotado.
- **Funções puras de formatação:** tempo relativo com singular e plural, data absoluta e percentual limitado.
- **Sem teste automatizado:** rede real da Anthropic, `codex app-server` real e interface. A interface é verificada manualmente no app instalado, com captura de tela, conferindo rodapé, painel, cores nos limiares, estados de erro e o card de Preferências.

## Out of Scope

- Oh My Pi e OpenCode (sem fonte de cota padrão; o OpenCode Go exige cookie do console).
- Troca de contas, várias contas por provedor e uso de créditos de renovação ("Use reset").
- Estimativa de custo, histórico de tokens e leitura de logs locais de sessão.
- Notificações do Windows ao cruzar limiares.
- Contas por chave de API (não informam cota de assinatura).
- Renovação de token OAuth pelo Phoenix.
- Escolha entre "% usado" e "% restante" e modos compacto e detalhado do rodapé.

## Further Notes

- O endpoint de uso do Claude não é documentado e há relatos de 429 agressivo ([anthropics/claude-code#31637](https://github.com/anthropics/claude-code/issues/31637)). O intervalo de 15 min, o respeito a `Retry-After` e a opção de desligar mitigam o risco. O Orca usa a mesma fonte com opção equivalente ([docs](https://orca.dev/docs/agents/usage-tracking)).
- Referência do protocolo do Codex e das peculiaridades de `primary` e `secondary`: [openai/codex#56932](https://github.com/openai/codex/discussions/56932).
- É a primeira vez que o Phoenix lê uma credencial de agente. O padrão ligado segue o Orca e é uma premissa: trocar para desligado não muda a arquitetura.
- Pendente de confirmação durante a implementação: o ambiente efetivo dos processos de chat (para herdar `CODEX_HOME` e `CLAUDE_CONFIG_DIR` na consulta avulsa) e o caminho de `.credentials.json` no Windows.
- Decisão posterior do usuário: quando o login do Claude Code estiver vencido ou ausente, a fonte Claude usa o login OAuth da Anthropic do Oh My Pi (`agent.db`, somente leitura), sem renová-lo.
- O próximo passo recomendado é `/phoenix-implement-plan` com esta spec.
