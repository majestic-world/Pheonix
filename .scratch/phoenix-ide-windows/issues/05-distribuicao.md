# 05: Medir e revisar a distribuição Windows integrada

Status: ready-for-agent

Fonte: [spec](../spec.md), histórias 34–35.

Bloqueado por: 04.

## Aceite pela janela

Medir em release as quatro metas da spec com carga reproduzível, validar a integração e revisar Standards e Spec desde a base fixa.

Evidências e commits: [registro de execução](../execution.md).

## Answer

Execução: resolved. Validação integrada local e revisão dos dois eixos concluídas. Correções em `81a7b85`; medição e evidências em `73b92d0`.

## Comments

Distribuição compilada com `cargo build --locked --release --bin phoenix`. Windows 11 build 26300, Ryzen 9 7900X3D, RTX 4070 Ti SUPER, tela a 119 Hz, 63,2 GiB utilizáveis e SSD Corsair MP700 PRO. Em 20 inicializações a quente, p95 até resposta visível ao clique: 263,3 ms; maior memória privada em repouso: 79,9 MiB. Sob o diff de 20 mil linhas e três produtores de 120 caracteres mais contador a cada 50 ms, 40 ecos e 40 trocas: p95 de 34,4 ms e 33,5 ms. Em carga, a árvore inteira usou 266,8 MiB privados, dos quais 100,4 MiB eram do Phoenix. Medidas desta máquina, não comparações com outros produtos.

Reprodução: `tests/window-timing.ps1`, `tests/load-window.mjs` e instruções no README. Medição por mudança de pixel na janela do processo, não por duração da chamada de automação.
