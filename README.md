# Phoenix IDE

Ambiente desktop local para Windows 11 x64, feito em Rust com GPUI, sem Electron. Hospeda as interfaces de terminal originais do PowerShell, Codex, Claude Code, Oh My Pi e OpenCode.

O **Navegador do projeto** abre uma aba para páginas HTTP(S), inclusive `localhost`. Use **Selecionar elemento** e clique no alvo para copiar seu HTML sanitizado, seletor e estilos sem acionar a página; `Esc` cancela. Volte ao chat ou terminal desejado e cole com `Ctrl+V`. Selecionar não altera o rascunho nem envia mensagens.

A visualização padrão é **Desktop**, com o tamanho disponível na aba. Escolha iPhone, iPad ou MacBook para testar o layout com outra resolução e outro *user agent*. A emulação usa o mesmo motor Edge, não o Safari. O Phoenix cria o [WebView2 Evergreen do Windows](https://developer.microsoft.com/microsoft-edge/webview2/#download) sob demanda, sem distribuir Chromium; fechar a aba libera seu controlador. Sem esse runtime, as outras abas continuam disponíveis.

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
