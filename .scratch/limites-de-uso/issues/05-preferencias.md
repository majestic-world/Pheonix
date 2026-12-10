# 05: Ligar e desligar cada provedor

Status: ready-for-agent

Fonte: [spec](../spec.md), decisões "Interface" (Preferências) e "Perfil persistido"; histórias 32–36, 43.

Bloqueado por: 01, 02, 03, 04.

O que entregar: card **Limites de uso** em Preferências com uma opção por provedor, persistida e mesclada entre instâncias.

## Critérios de aceite

- [ ] Desligar remove chip e linha, cancela consultas, descarta o retrato e ignora eventos ao vivo.
- [ ] A escolha sobrevive ao reinício; sem provedores ligados, o botão do rodapé some.

## Evidências de implementação
