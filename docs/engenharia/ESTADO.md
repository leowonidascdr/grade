# Estado do Grade

- Raiz — `/home/leonidas/Projetos/autodraw/Grade`
- Marco 0, tarefa [ENG-001](BACKLOG.md), integrado pelo PR #1. Em 8 de dezembro de 2026, foi confirmada CI aprovada no PR e em `main` no commit de merge `bdaf794`, além da visibilidade privada do remoto. A API reportou `protected: false` para a branch, e o PR não contém revisão formal. Esses dois itens seguem pendentes para encerrar o marco.
- Marco 1, tarefa [ENG-002](BACKLOG.md#eng-002--prova-de-integração-com-tracedraw), concluída no escopo da prova. O [PR #2](https://github.com/leowonidascdr/grade/pull/2) foi integrado em `main` no commit `85f469f`, com [CI pós-merge aprovada](https://github.com/leowonidascdr/grade/actions/runs/48080444868). O responsável priorizou TraceDraw no Linux e deixou CorelDRAW para um incremento posterior no Windows.
- Implementação em `main` — Cargo Workspace mínimo com a condição de quantidade de LIS-01 e plugin de prova TraceDraw isolado do workspace Rust. Consulte os [testes de LIS-01](../../crates/grade-core/tests/quantity.rs) e o [roteiro do plugin](../../connectors/tracedraw/eng-002/README.md).
- Marco 2, primeiro recorte do ENG-003 — catálogo em memória, seleção de vestimentas no rascunho e proteção contra inclusão duplicada no projeto. Em revisão local na branch `feat/eng-003-u01`. O aceite da fundação está no commit local `8f84a1b`, na branch `docs/eng-001-aceite`. A retomada do recorte depende de revisão humana e CI no PR. [Cartão](BACKLOG.md#eng-003--primeiro-recorte-de-domínio-de-u01) · [Evidências](VERIFICACAO.md#eng-003--primeiro-recorte-de-domínio-de-u01).

Os [originais, transcrições e hashes](../especificacoes/MANIFESTO.md) estão na árvore. O [README](../../README.md) apresenta como preparar e operar o workspace. As [evidências e pendências](VERIFICACAO.md) registram o que foi possível conferir.

## Retomada

1. Registrar o aceite formal da fundação e tratar a proteção de `main` com o responsável. A matriz atual mantém os três runners autorizados.
2. Alinhar as referências vigentes à nova ordem dos editores antes de adotar a integração de produção. Tratar os achados técnicos de D07/D02/D03 no desenho do conector.

A fundação segue com três runners, conforme autorizado pelo responsável. A verificação em Apple Silicon fica pendente de ambiente macOS ARM nativo antes de liberar para essa plataforma.

## Decisões em aberto

D01–D10 continuam abertas na [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt), seção “Decisões que exigem revisão humana”. A arquitetura detalhada, enquadramento IPC, esquema e durabilidade, configuração de renderização/desempenho, servidor/pagamentos, autorização e cadeia de atualização seguem as pendências do [registro tecnológico §12](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt). O provedor e a matriz para CI constam como proposta na [ADR-0001](../adr/0001-ambiente-de-verificacao.md).
