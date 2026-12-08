# Estado do Grade

- Raiz — `/home/leonidas/Projetos/autodraw/Grade`
- Marco 0, tarefa [ENG-001](BACKLOG.md), em verificação. Rust 1.100.1, `Cargo.lock` e Red/Green conferidos. Os cinco gates passaram no terminal do responsável.
- Git — `main` local. Commit inicial `b84b499`. O responsável relatou os cinco gates locais aprovados após `805958e`. Remoto privado e CI aguardam confirmação.
- Implementação atual — Cargo Workspace mínimo e teste da condição de quantidade de LIS-01. Consulte os [testes da regra](../../crates/grade-core/tests/quantity.rs) e a [implementação](../../crates/grade-core/src/lib.rs).

Os [originais, transcrições e hashes](../especificacoes/MANIFESTO.md) estão na árvore. O [README](../../README.md) apresenta como preparar e operar o workspace. As [evidências e pendências](VERIFICACAO.md) registram o que foi possível conferir.

## Retomada

1. Confirmar o destino privado e autorizar ações remotas antes de vincular, executar CI e verificar proteção de `main`.
2. Submeter a fundação à revisão e ao aceite do responsável. Somente depois, considerar ENG-002, com PLG-01/02, MOD-03/04, D07/D02/D03 e a seção 13 das diretrizes.

A fundação segue com três runners, conforme autorizado pelo responsável. A verificação em Apple Silicon fica pendente de ambiente macOS ARM nativo antes de liberar para essa plataforma.

## Decisões em aberto

D01–D10 continuam abertas na [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt), seção “Decisões que exigem revisão humana”. A arquitetura detalhada, enquadramento IPC, esquema e durabilidade, configuração de renderização/desempenho, servidor/pagamentos, autorização e cadeia de atualização seguem as pendências do [registro tecnológico §12](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt). O provedor e a matriz para CI constam como proposta na [ADR-0001](../adr/0001-ambiente-de-verificacao.md).
