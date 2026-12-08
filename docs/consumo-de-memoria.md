# Consumo de memória em sessões longas

Análise estática do código (versão 0.6.0) sobre o que pode elevar a memória do Phoenix ao longo de muitas horas gerando código com agentes. Nada foi medido em execução: os tamanhos são estimativas de leitura e estão marcados como tal. Os caminhos de arquivo são relativos a `src/`.

## Resumo

O maior crescimento sem teto vem do transcript do chat, que nunca descarta mensagens. Depois vêm o scrollback dos terminais, multiplicado por aba e por projeto estacionado, e os caches do GPUI, que ficam presos até o fim do processo. Os canais entre o agente e a interface têm limite e aplicam backpressure, então um agente rápido não enche a memória por si só.

## Crescimento sem limite

| # | Onde | O que acontece | Magnitude |
|---|---|---|---|
| 1 | `chat_view/timeline.rs:435` (`Timeline.messages`) | Nenhuma mensagem é removida ou compactada. Cada `Message` guarda o texto inteiro em `Body.blocks` (blocos de 4 KiB), inclusive as ocultas ou recolhidas. Os adaptadores só limitam um frame a 8 MiB (`chat.rs:243`); nenhum limita o resultado de ferramenta. O `aggregatedOutput` do Codex (`chat/codex.rs`, `render_item`) e o `Resultado (...)` do Claude (`chat/claude/output.rs`) entram inteiros. | Cresce com tool calls, diffs e raciocínio. É o maior candidato. |
| 2 | `chat_view/timeline.rs:188` (`Block::passages`) | O cache é preenchido na primeira renderização e nunca é liberado. Quando o bloco mistura prosa e código, `Passage.text` copia o trecho. | Cerca de 1–2× o texto já renderizado (estimativa). |
| 3 | `chat.rs:374` (stderr do agente) | Cada linha de stderr (até 4 KiB) é anexada com `append: true` à chave `process:stderr`. Um agente verboso gera uma mensagem sem teto, e cada anexo dispara resize e remeasure do `ListState`. Entre turnos o stderr continua entrando na mensagem do último turno. | Ilimitado com agente barulhento. |
| 4 | `chat_view/tracker.rs:80` (`Tracker.workers`, `by_id`, `order`) | Cada subagente cria uma linha permanente; o id inclui `turn:call:index` (`chat/acp/work.rs`), único por turno. `order.retain` e `order.insert` são O(n). | Pouca memória; cresce sem fim. |
| 5 | `chat/acp.rs:70-72` (`message_origins`, `tool_origins`), `chat/claude.rs:38` (`results`), `chat/codex/progress.rs:11` (`workers`) | Mapas de ids nunca limpos durante a sessão. | Dezenas de bytes por entrada; só pesa com milhares de turnos. |

## Platô alto, multiplicado por abas e projetos

- **Scrollback do terminal** (`session.rs:97`, `Config::default()`): o fork do alacritty usa `scrolling_history: 10000` (`vendor/alacritty-terminal/src/term/mod.rs:380` no checkout `zgx`). Com ~200 colunas e ~24–32 B por célula (estimativa), são 50–65 MB por terminal cheio. Vale para terminais de Codex e Claude e para run configs (`run.rs:329`). O custo se repete por aba e continua alocado com a aba em segundo plano.
- **Projetos estacionados** (`main.rs:82`, `parked`): mantém todas as abas do projeto, ou seja, chats com timeline completa, terminais com scrollback e WebView2. `parked_reviews` (`main.rs:97`) mantém um `Review` com watcher recursivo. `workspace.rs:718-727` remove `parked` ao tirar um projeto, mas não remove `parked_reviews` nem `git_results`.
- **Índice de `@arquivos`** (`chat_view/mention_files.rs:5-6`): até 100 mil caminhos e 16 MiB, mais a cópia em minúsculas, por aba de chat. `chat_view/completion.rs` o reescaneia a cada 15 s enquanto o autocompletar está aberto e o mantém depois.
- **WebView2**: a memória fica no processo `msedgewebview2`, fora do heap do Phoenix. Abas ocultas recebem só `SetIsVisible(false)` (`browser.rs`, `hide`), sem suspensão nem limpeza de cache. O painel de recursos mede esse processo.

## Retenção no cache global do GPUI

- **Imagens coladas** (`chat_image.rs:133`): `img(Arc<Image>)` passa por `window.use_asset::<ImageDecoder>` (gpui-pre-0.3.15, `elements/img.rs:540`) sem `ImageCache` próprio. O cache global de assets não tem evicção. Cada miniatura (até 224 px, ~200 KB decodificada, estimativa) fica em memória e no atlas da GPU até o fim do processo, mesmo depois de a mensagem sair da tela.
- **`Session.images`** (`session.rs:186`): acumula `TempPath` de imagens coladas no terminal. Ocupa só disco.

## Picos que o alocador pode não devolver

- **`read_pipe`** (`chat.rs:269-299`): o buffer `line` só recebe `clear()`. Depois de um frame grande (até 8 MiB), cada pipe mantém essa capacidade até o fim; há duas pipes por sessão.
- **`serde_json::Value`** de um frame de 8 MiB pode ocupar várias vezes esse tamanho, e a fila interna aceita 32 frames (`chat.rs:337`). O pico é transitório, mas o heap do Windows tende a manter o RSS alto depois.
- **Snapshots do Git** (`repository.rs:629`): `status --untracked-files=all --ignored=matching` roda a cada evento do watcher recursivo, com no mínimo 1 s entre leituras (`review.rs:41`). `count_untracked` lê até 1 MiB por arquivo novo. Um agente que gera muitos arquivos não ignorados causa churn de alocação; os dados são substituídos, não acumulam. O watcher coalesce bem (`changes.rs`, `bounded(1)`).

## O que já está contido

- Canais com backpressure: `bounded(32)` e `bounded(128)` em `chat.rs`. O `unbounded` de ações do usuário não acumula dados do agente.
- `Timeline.keys` é limpo a cada turno (`new_turn`).
- Diffs limitados a 4 MiB e 64 mil linhas (`repository.rs:1030`) e `HISTORY_LIMIT` de 300 commits.
- `Attachments.reset()` descarta os bytes originais da imagem no envio; só a miniatura sobrevive.
- `ChatSession::drop` encerra o Job e `Browser::close` chama `controller.Close()`.
- O cache `TOOL_LOGOS` (`chrome.rs:33`) é limitado por DPI e tema.
- O cache `commit_files` (`review.rs:199`) só cresce por clique do usuário.

## Lacunas da análise

- O histórico de undo do editor não foi inspecionado (`gpui-kit` reexporta outro crate). Documentos abertos que o agente reescreve podem acumular histórico.
- O tamanho real de `Cell` no fork do alacritty não foi verificado.
- Nenhum RSS foi medido.

## Como confirmar

1. Abra uma sessão longa com o painel "Recursos" aberto e compare `app.bytes` (Phoenix) com o processo do navegador.
2. Para separar o transcript (#1) do terminal, use um build com `dhat` ou `heaptrack`.
3. Repita com um agente de stderr verboso (#3) e com um `cat` de arquivo grande para confirmar o impacto de #1 e #3.
