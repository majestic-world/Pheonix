# 05: Ligar e desligar cada provedor

Status: done

Fonte: [spec](../spec.md), decisões "Interface" (Preferências) e "Perfil persistido"; histórias 32–36, 43.

Bloqueado por: 01, 02, 03, 04.

O que entregar: card **Limites de uso** em Preferências com uma opção por provedor, persistida e mesclada entre instâncias.

## Critérios de aceite

- [x] Desligar remove chip e linha, cancela consultas, descarta o retrato e ignora eventos ao vivo.
- [x] A escolha sobrevive ao reinício; sem provedores ligados, o botão do rodapé some.

## Evidências de implementação
- `63c7adb`. Teste de mesclagem entre instâncias em `workspace.rs`. Janela real: desligar remove chip e botão, `projects.json` grava `false`, reiniciar mantém, religar consulta na hora.
