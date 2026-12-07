# Phoenix IDE

Ambiente desktop local para Windows 11 x64, feito em Rust com GPUI, sem Electron. Hospeda as interfaces de terminal originais do PowerShell, Codex, Claude Code, Oh My Pi e OpenCode.

O **Navegador do projeto** abre páginas HTTP(S), inclusive `localhost`, ao lado do chat. Abra um chat do projeto, informe o endereço e clique em **Selecionar elemento**. Clique no alvo para anexá-lo sem acionar a página; `Esc` cancela. Clique no nome do elemento no rascunho para conferir os dados. Somente **Enviar** entrega o contexto ao agente. O Phoenix usa o [WebView2 Evergreen do Windows](https://developer.microsoft.com/microsoft-edge/webview2/#download) sob demanda, sem distribuir Chromium. Sem esse runtime, os outros painéis continuam disponíveis.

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
