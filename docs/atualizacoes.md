# Atualizações no Windows

Ao abrir, o Phoenix consulta em segundo plano a [release mais recente](https://github.com/majestic-world/Phoenix/releases/latest). Se houver uma versão mais nova com instalador, aparece um aviso no canto inferior direito. Você pode dispensá-lo ou acompanhar o download ali. Sem conexão, sem instalador ou sem versão nova, o Phoenix abre normalmente e não mostra erro.

Depois do download, o Phoenix avisa se há documentos não salvos ou sessões que serão encerradas, abre o Inno Setup e sai. A instalação fica a cargo do assistente. Para publicar uma atualização, gere o instalador com `make dist`, publique a tag correspondente à versão do `Cargo.toml` e anexe `Phoenix.Installer.exe` à release marcada como **Latest**.
