# Fluxo de engenharia

Use o [backlog local](BACKLOG.md) como quadro oficial. Migre como uma ação explícita se o provedor privado for aprovado. Fluxo de um cartão:

**Backlog → Pronto → Em desenvolvimento → Em revisão → Verificação/aceite → Concluído**

Registre bloqueios no estado em que surgirem, com causa e ação para desbloqueio. Limite a uma implementação ativa por responsável, uma tarefa em revisão e uma em verificação. Priorize finalizar antes de puxar outro cartão.

## Definition of Ready

Identifique requisito e objetivo observável. Acorde exemplos positivos, negativos e efeitos colaterais. Identifique fronteiras, estratégia e dados de teste, riscos e reversão. Resolva decisões impeditivas ou formule uma investigação explícita. Dimensione a alteração para revisão humana.

## Definition of Done

A tarefa atende aos critérios rastreados e preserva as fronteiras. Testes de comportamento, falhas e regressão passam. Documentação, compatibilidade, migração e recuperação estão atualizadas conforme o escopo. A revisão humana está registrada, e os gates obrigatórios do commit integrado passam em `main`. Ensaio visual ou com editor real é exigido quando aplicável. Vincule evidências ao cartão e registre separadamente homologação e liberação.

## Operação cotidiana

Comece pela `main` atualizada, confira mudanças locais e abra uma branch curta para o cartão. Pratique Red, Green e Refactor em incrementos pequenos. Registre comandos e resultados, rode `sh scripts/verify.sh` e inspecione o diff integral. Use commits atômicos com ID e prefixo `feat:`, `fix:`, `refactor:`, `test:`, `docs:`, `build:`, `ci:` ou `chore:`.

Use o [modelo de PR](../../.github/PULL_REQUEST_TEMPLATE.md) na revisão. Um segundo mantenedor deve revisar quando disponível. Para mantenedor único, registre autorrevisão humana em etapa separada. Integração exige autorização e gates aplicáveis. Registre o commit integrado e a validação pós-merge. Em caso de CI indisponível, anote as verificações locais e mantenha pendente o gate remoto.

Ao encerrar a sessão, atualize [ESTADO.md](ESTADO.md), o cartão e as evidências. Revise riscos, defeitos, branches, WIP e checks semanalmente. Consulte as [Diretrizes de engenharia §§3–4 e 7–12](../especificacoes/MANIFESTO.md) para detalhes de aceite, segurança, defeitos e releases. Use o [roteiro §15](../referencias/Grade_Roteiro_de_Inicializacao_e_Operacao.txt) na revisão humana.
