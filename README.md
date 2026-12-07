# Phoenix IDE

Ambiente desktop local para Windows 11 x64. Hospeda as interfaces de terminal originais do PowerShell, Codex, Claude Code, Oh My Pi e OpenCode. Feito em Rust com GPUI, sem Electron ou WebView.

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
