# Verificação no Windows

Os cenários em `tests/*.mjs` recebem o adaptador de automação de janela `computer` do omp. `verifyPowerShell` usa um arquivo sentinela para conferir o diretório inicial. `verifyIndex` lança o Phoenix com preferências isoladas, interage com o painel e confere o índice com Git. `measureInteraction` prepara uma worktree temporária, quatro terminais e um diff de 20 mil linhas. Execute os cenários de janela separadamente, a partir da raiz, sem outra janela do mesmo executável. Os cenários de medição usam a disposição de referência a 100% de escala e exigem a janela descoberta.
`verifyMerge` abre o projeto por uma subpasta, com o ambiente inicial apontando para outro repositório, e verifica o cancelamento pelo teclado, a invalidação do destino e quais referências o merge realmente alterou.

`verifyChat` usa um agente ACP de teste local, sem rede ou credenciais, para verificar os dois modos de abertura, a mudança de configuração, uma rajada de 1.000 fragmentos, a recusa de uma permissão e o cancelamento de um turno.
`verifyChatPermission` usa um Claude simulado localmente para verificar quatro etapas de raciocínio, as prévias de `Write` e `Edit` antes de os últimos fragmentos chegarem e a recusa de um pedido que oferece aprovação por sessão.

`verifyBrowserPanel` usa perfil temporário e agente local. Passe `verifyNavigation`, `verifyDelivery` ou `verifyCancellation` como `scenario` para testar, respectivamente, histórico entre projetos e recuperação HTTP, seleção até a mensagem recebida pelo agente, ou cancelamento. A opção `missingRuntime: true` muda o caminho de runtime somente para o processo de teste; não remova o Evergreen da máquina de desenvolvimento. A instalação aceita, recusada e offline precisa ser exercitada com o instalador real em Windows descartável.

Para medir abertura a quente sem agentes, forneça uma pasta de trabalho e um diretório temporário de preferências vazio:

```powershell
$profileDir = Join-Path $env:TEMP ([guid]::NewGuid())
New-Item -ItemType Directory $profileDir | Out-Null
.\tests\window-timing.ps1 -Executable (Resolve-Path .\target\release\phoenix.exe) -Directory $PWD -ProfileRoot $profileDir -Samples 20
```

O cronômetro para quando a janela apresenta a resposta ao clique, não quando o comando de entrada retorna. As medições de interação usam uma célula de terminal colorida como confirmação visível da tecla e da troca de aba.
