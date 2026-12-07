# Phoenix IDE

Ambiente desktop local para Windows 11 x64, feito em Rust com GPUI, sem Electron. Hospeda as interfaces de terminal originais do PowerShell, Codex, Claude Code, Oh My Pi e OpenCode.

O **Navegador do projeto** abre uma aba para páginas HTTP(S), inclusive `localhost`. Use **Selecionar elemento** e clique no alvo para copiar seu HTML sanitizado, seletor e estilos sem acionar a página; `Esc` cancela. Volte ao chat ou terminal desejado e cole com `Ctrl+V`. Selecionar não altera o rascunho nem envia mensagens.

A visualização padrão é **Desktop**, com o tamanho disponível na aba. Escolha iPhone, iPad ou MacBook para testar o layout com outra resolução e outro *user agent*. A emulação usa o mesmo motor Edge, não o Safari. O Phoenix cria o [WebView2 Evergreen do Windows](https://developer.microsoft.com/microsoft-edge/webview2/#download) sob demanda, sem distribuir Chromium; fechar a aba libera seu controlador. Sem esse runtime, as outras abas continuam disponíveis.

Nos perfis iPhone e iPad, o mouse simula toque e a página detecta cinco pontos de contato. No MacBook, o mouse continua como mouse: o WebView2 não simula a ausência de uma tela sensível ao toque. Se o Windows informar pontos de contato físicos, a página continuará detectando esses pontos também no perfil MacBook. Voltar a **Desktop** restaura os valores nativos.

Ao trocar de dispositivo, o layout CSS acompanha a nova orientação sem recarregar a página: iPhone e iPad ficam em retrato, e MacBook, em paisagem. No documento já aberto, porém, o WebView2 para Windows pode manter o valor anterior de `screen.orientation.type`. Para consultar essa propriedade no novo perfil, recarregue a página ou navegue para outro documento.

## Skills para agentes

O Phoenix distribui cinco skills em `skills/`: `phoenix-start-repository`, `phoenix-create-plan`, `phoenix-implement-plan`, `phoenix-code-review` e `phoenix-clean-repository`. Elas são instaladas no agente, independentemente do aplicativo Windows.

Na raiz do projeto que vai usar as skills, escolha quais instalar ou indique uma pelo nome:

```bash
npx skills add majestic-world/Phoenix
npx skills add majestic-world/Phoenix --skill phoenix-create-plan
```

Use `npx skills check` para consultar atualizações e `npx skills update` para aplicá-las. O [CLI `skills`](https://github.com/vercel-labs/skills) acompanha o conteúdo publicado no Git; `metadata.version` identifica a versão de cada skill, independentemente da versão do IDE. Mantenha `skills-lock.json` no projeto consumidor para reproduzir a instalação.

As dependências do fluxo original são separadas: `phoenix-start-repository` usa `setup-matt-pocock-skills`; `phoenix-implement-plan` usa `tdd` e `code-review` (não `phoenix-code-review`). A passagem opcional de plano para spec usa `to-spec`.

## Extensões do Oh My Pi

O [marketplace do OMP](https://github.com/can1357/oh-my-pi/blob/main/docs/marketplace.md) permite instalar as extensões separadamente, sem npm. `phoenix-endpoint` adiciona o comando `/endpoint` para gerenciar provedores e modelos; `phoenix-turn-time` mostra duração e tokens ao fim de cada turno.

```bash
omp plugin marketplace add majestic-world/Phoenix
omp plugin install phoenix-endpoint@phoenix
omp plugin install phoenix-turn-time@phoenix
```

Para atualizar, primeiro busque o catálogo e depois atualize as extensões instaladas:

```bash
omp plugin marketplace update phoenix
omp plugin upgrade phoenix-endpoint@phoenix
omp plugin upgrade phoenix-turn-time@phoenix
```

Reinicie a sessão do OMP para carregar os módulos novos. A instalação é por usuário; use `--scope project` na instalação e na atualização se quiser limitar a extensão ao projeto atual. Se já usa uma cópia manual da extensão, retire-a da pasta de carregamento antes de reiniciar para evitar o carregamento em duplicidade.

No Windows, o OMP 19.4.8 pode confirmar a instalação e ainda falhar em `omp plugin list` com `EUNKNOWN: realpath` no vínculo do plugin. Nesse caso, o catálogo foi instalado, mas isso não confirma que a extensão está ativa. Verifique `/endpoint` ou o indicador de duração numa nova sessão antes de retirar sua instalação anterior em definitivo.

## Build

Requisitos: Rustup, compilador MSVC x64 e Windows SDK. Git for Windows é necessário para o painel Git. As CLIs dos agentes são instaladas por você.

```powershell
cargo build --locked --release --bin phoenix
.\target\release\phoenix.exe
```

Com `make`:

| Comando | Ação |
| --- | --- |
| `make build` | compila em release |
| `make run` | abre o perfil `fast` |
| `make dev` | abre em debug |
| `make dist` | gera `dist\Phoenix Installer.exe` (requer Inno Setup 6) |

## Documentação

- [Projetos, terminal e abas](docs/projetos-e-terminal.md)
- [Chat dos agentes](docs/chat.md)
- [Arquivos e Git](docs/arquivos-e-git.md)
- [Preferências](docs/preferencias.md)
- [Atualizações](docs/atualizacoes.md)
- [Verificação no Windows](docs/testes.md)
- [Changelog](CHANGELOG.md)
