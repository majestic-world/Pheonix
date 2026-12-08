# Consumo de memória em sessões longas

Análise estática do código (versão 0.6.0) sobre o que pode elevar a memória do Phoenix ao longo de muitas horas gerando código com agentes. As correções listadas em "Corrigido" entraram na versão 0.7. Nada foi medido em execução: os tamanhos são estimativas de leitura e estão marcados como tal. Os caminhos de arquivo são relativos a `src/`.

## Resumo

O transcript do chat não descarta mensagens, mas cada saída de ferramenta, diff e diagnóstico passou a ter teto de 256 KiB. Depois vêm o scrollback dos terminais, multiplicado por aba e por projeto estacionado, e o índice de `@arquivos` por aba. Os canais entre o agente e a interface têm limite e aplicam backpressure, então um agente rápido não enche a memória por si só.

## Corrigido

| # | Onde | Antes | Agora |
|---|---|---|---|
| 1 | `chat_view/timeline.rs` (`Body::push`, `OUTPUT_BYTES`) | O resultado de ferramenta entrava inteiro: o `aggregatedOutput` do Codex (`chat/codex.rs`, `render_item`), o `Resultado (...)` do Claude (`chat/claude/output.rs`) e o conteúdo ACP. Só o frame tinha limite (8 MiB, `chat.rs`). | Mensagens `Tool`, `Code`, `Info` e `Error` guardam até 256 KiB e terminam com um aviso de corte. Um snapshot substituto recomeça a contagem. Respostas e prompts continuam inteiros. |
| 2 | `chat.rs` (stderr, chave `process:stderr`) | Um agente verboso gerava uma mensagem sem teto, e cada linha anexada disparava resize e remeasure do `ListState`. | O mesmo teto vale para o stderr. Depois do corte, novos anexos são descartados sem tocar no `ListState`. |
| 3 | `chat.rs` (`read_pipe`) | Depois de um frame grande, o buffer `line` mantinha até 8 MiB por pipe até o fim da sessão. | A capacidade volta a no máximo 64 KiB antes de cada leitura. |
| 4 | `chat_image.rs` (`release`), `chat_view.rs` | As miniaturas decodificadas ficavam no cache global de assets do GPUI e no atlas mesmo depois de a aba de chat fechar. | Ao liberar a aba, as miniaturas do transcript e dos anexos saem do cache e do atlas. |
| 5 | `workspace.rs` (`forget_project`) | Remover um projeto mantinha a mensagem pendente em `git_results`. | A entrada é removida junto com o projeto. |

## Crescimento sem limite que permanece

| Onde | O que acontece | Magnitude |
|---|---|---|
| `chat_view/timeline.rs` (`Timeline.messages`) | Nenhuma mensagem é removida. Respostas e raciocínio não têm teto; cada saída de ferramenta tem 256 KiB no máximo. | Cresce com o número de turnos e tool calls. |
| `chat_view/timeline.rs` (`Block::passages`) | O cache é preenchido na primeira renderização e nunca é liberado. `Passage.text` só copia o trecho quando o bloco tem marcação inline (`**`, `` ` ``) ou mistura prosa e código; prosa simples compartilha o `SharedString` do bloco. | Até cerca de 1× o texto já renderizado (estimativa). |
| `chat_view/tracker.rs` (`workers`, `by_id`, `order`) | Cada subagente cria uma linha permanente; o id inclui `turn:call:index` (`chat/acp/work.rs`). `order.retain` e `order.insert` são O(n). | Pouca memória. |
| `chat/acp.rs` (`message_origins`, `tool_origins`), `chat/claude.rs` (`results`), `chat/codex/progress.rs` (`workers`) | Mapas de ids nunca limpos durante a sessão. | Dezenas de bytes por entrada. |

## Platô alto, multiplicado por abas e projetos

- **Scrollback do terminal** (`session.rs`, `DEFAULT_HISTORY`): cada terminal guarda 10.000 linhas por padrão; desde a 0.7, Preferências → Histórico do terminal oferece 1.000, 5.000, 10.000 ou 20.000, e a escolha vale também para os terminais abertos (`Session::set_history`). O histórico cresce em blocos de 1000 linhas (`grid/storage.rs`, `MAX_CACHE_SIZE` no fork `zgx` do alacritty), então só ocupa memória quando a saída o enche. `Cell` tem `char`, duas `Color`, `Flags` (`u16`) e `Option<Arc<CellExtra>>`: 24 B pelo layout (não medido). Com 200 colunas, são cerca de 48 MB por terminal cheio com 10.000 linhas. Vale para terminais de Codex e Claude e para run configs, por aba, inclusive em segundo plano. Mudar a largura refaz a quebra de todo o histórico (`grid/resize.rs`), então o custo do redimensionamento também acompanha o número de linhas.
- **Projetos estacionados** (`main.rs`, `parked`): mantêm todas as abas do projeto, ou seja, chats com timeline completa, terminais com scrollback e WebView2. `parked_reviews` só guarda um `Review` enquanto há escrita Git pendente; `release_parked_review` o libera quando a escrita termina.
- **Índice de `@arquivos`** (`chat_view/mention_files.rs`): até 100 mil caminhos e 16 MiB, mais a cópia em minúsculas, por aba de chat. `chat_view/completion.rs` o reescaneia a cada 15 s enquanto o autocompletar de arquivos está aberto e o mantém depois para responder de imediato na próxima menção.
- **WebView2**: a memória fica no processo `msedgewebview2`, fora do heap do Phoenix. Abas ocultas recebem só `SetIsVisible(false)` (`browser.rs`, `hide`), sem suspensão nem limpeza de cache. O painel de recursos mede esse processo.

## Retenção no cache global do GPUI

- **Imagens coladas** (`chat_image.rs`): `img(Arc<Image>)` sempre passa pelo cache global de assets (`elements/img.rs` do gpui-pre-0.3.15 ignora o `ImageCache` para `ImageSource::Image`). Enquanto a aba está aberta, cada miniatura (até 224 px, ~200 KB decodificada) fica em memória, inclusive a de um anexo apagado antes do envio. A liberação acontece ao fechar a aba.
- **`Session.images`** (`session.rs`): acumula `TempPath` de imagens coladas no terminal. Ocupa só disco.

## Picos transitórios

- **`serde_json::Value`** de um frame de 8 MiB pode ocupar várias vezes esse tamanho, e a fila interna aceita 32 frames (`chat.rs`). O pico é transitório, mas o heap do Windows tende a manter o RSS alto depois.
- **Snapshots do Git** (`repository.rs`): `status --untracked-files=all --ignored=matching` roda a cada evento do watcher recursivo, com no mínimo 1 s entre leituras (`review.rs`). `count_untracked` lê até 1 MiB por arquivo novo. Os dados são substituídos, não acumulam; o watcher coalesce eventos (`changes.rs`, `bounded(1)`).

## O que já está contido

- Canais com backpressure: `bounded(32)` e `bounded(128)` em `chat.rs`. O `unbounded` de ações do usuário não acumula dados do agente.
- `Timeline.keys` é limpo a cada turno (`new_turn`).
- Diffs do painel Git limitados a 4 MiB e 64 mil linhas (`repository.rs`) e `HISTORY_LIMIT` de 300 commits.
- `Attachments.reset()` descarta os bytes originais da imagem no envio; só a miniatura sobrevive.
- `ChatSession::drop` encerra o Job e `Browser::close` chama `controller.Close()`.
- O cache `TOOL_LOGOS` (`chrome.rs`) é limitado por DPI e tema.
- O cache `commit_files` (`review.rs`) só cresce por clique do usuário.

## Lacunas da análise

- O histórico de undo do editor não foi inspecionado (`gpui-kit` reexporta outro crate). Documentos abertos que o agente reescreve podem acumular histórico.
- Nenhum RSS foi medido.

## Como confirmar

1. Abra uma sessão longa com o painel "Recursos" aberto e compare `app.bytes` (Phoenix) com o processo do navegador.
2. Para separar o transcript do terminal, use um build com `dhat` ou `heaptrack`.
3. Repita com um agente de stderr verboso e com um `cat` de arquivo grande: a mensagem deve parar em 256 KiB com o aviso de corte.
