# Execução — navegador WebView2

Fonte: [spec](spec.md). Checkout atual: dev. Base: 40558c5247bd9dead18ee0085dc3273e67ab96ef. Índice inicialmente limpo; diretório da spec preexistente não rastreado.

Ordem: 01 → 02 → 03 → 04 → 05. Fronteiras confirmadas: janela real até agente local, contratos de quatro transportes e instalação em Windows descartável. Decisão posterior do usuário: teste em dois monitores com escalas diferentes fica para o futuro; não bloqueia os marcos atuais.

## Ticket 01 — integração nativa

- Botão **Navegador do projeto** abre o controlador nativo Evergreen sob demanda. O perfil web fica fora do perfil pessoal do Edge. A criação COM é assíncrona na thread da janela: a alternativa que bombeava mensagens dentro do clique causou reentrada no GPUI e foi descartada.
- Build: `cargo build --locked --profile fast`. Ensaio de janela: `verifyBrowserPanel` em `tests/browser-window.mjs`, com o executável copiado para perfil temporário, um agente ACP local e a variante `missingRuntime: true` (caminho de runtime inexistente apenas no processo de teste).
- Evidências locais: página renderizada; clique no controle da página abriu seu conteúdo; maximizar/restaurar reposicionou o alvo; menu de aba e modal deixaram de expor a página enquanto abertos; clique e digitação no chat, fechamento e reabertura. Com runtime indisponível, aviso apresentado e rascunho editável. Não equivale à matriz do instalador.
- Commit `fb4093c`. Ensaio entre monitores adiado explicitamente pelo usuário, não executado.

## Marcos seguintes

- 02 — `e675e29`: dois servidores locais, endereço inválido, redirecionamento, histórico de ida e volta, isolamento de projeto e recarga após recuperação do servidor passaram pela janela real.
- 03 — `fe9a3d9`: seleção nativa do botão Salvar de um formulário via WebView2, sem submeter o formulário. Captura em contexto JS isolado; nenhuma ponte de mensagens exposta ao site.
- 04 — `f59ce4f`: teste ponta a ponta com agente ACP local, nenhum prompt antes de Enviar, retorno do teclado ao rascunho, mesma captura após navegar, instrução em ordem, sem valores sensíveis do fixture. Seis testes de anexos e 110 testes de chat passaram.
- Revisão de padrões e spec — `7cd494d`: o conteúdo da página não participa da resolução de skills do Codex. A janela real passou nos cenários de cancelamento, perda do destino, troca de projeto e chat, formulário após rolagem, limite de 8 KiB e igualdade exata entre a prévia e o bloco recebido no ACP. O cenário misto verificou remoção, desfazer e refazer com imagem e duas seleções.
- 05 — `cargo build --locked --release --bin phoenix` e Inno Setup 6.7.3 geraram `dist/Phoenix Installer.exe`; o compilador empacotou somente `phoenix.exe`. Em uma variante de ensaio do instalador com identidade temporária, sem atalhos e sem registro de desinstalação, o arquivo instalado tinha o mesmo SHA-256 da release. Executado diretamente da pasta de instalação, passou em `verifyDelivery` e `verifyDestinations` com Evergreen presente.
- Aceite final **parcial**. Falta usar o instalador original em Windows descartável sem Evergreen: aceitar, recusar, testar offline e recuperar instalando o runtime depois. `Get-VM` recusado pela autorização do Hyper-V; Windows Sandbox indisponível. O teste com o runtime invisível somente ao processo não substitui esses cenários.
