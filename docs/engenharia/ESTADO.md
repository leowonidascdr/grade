# Estado do Grade

- Raiz — `/home/leonidas/Projetos/autodraw/Grade`
- Marco 0, tarefa [ENG-001](BACKLOG.md), concluído com aceite do responsável em 9 de dezembro de 2026. A fundação foi integrada pelo PR #1, com CI aprovada no PR e no merge `bdaf794`. A proteção de `main` está indisponível no plano atual do remoto privado. O responsável confirmou integração somente por PR, com revisão humana e CI verde. [Evidências e aceite](VERIFICACAO.md#retomada-do-aceite-da-fundação).
- Marco 1, tarefa [ENG-002](BACKLOG.md#eng-002--prova-de-integração-com-tracedraw), concluída no escopo da prova. O [PR #2](https://github.com/leowonidascdr/grade/pull/2) foi integrado em `main` no commit `85f469f`, com [CI pós-merge aprovada](https://github.com/leowonidascdr/grade/actions/runs/48080444868). O responsável priorizou TraceDraw no Linux e deixou CorelDRAW para um incremento posterior no Windows.
- Implementação em `main` — Cargo Workspace mínimo com a condição de quantidade de LIS-01 e plugin de prova TraceDraw isolado do workspace Rust. Consulte os [testes de LIS-01](../../crates/grade-core/tests/quantity.rs) e o [roteiro do plugin](../../connectors/tracedraw/eng-002/README.md).
- Marco 2, primeiro recorte do ENG-003 — catálogo em memória, seleção de vestimentas no rascunho e proteção contra inclusão duplicada no projeto. Em revisão local na branch `feat/eng-003-u01`. O aceite da fundação está no commit local `8f84a1b`, na branch `docs/eng-001-aceite`. A retomada do recorte depende de revisão humana e CI no PR. [Cartão](BACKLOG.md#eng-003--primeiro-recorte-de-domínio-de-u01) · [Evidências](VERIFICACAO.md#eng-003--primeiro-recorte-de-domínio-de-u01).

Os [originais, transcrições e hashes](../especificacoes/MANIFESTO.md) estão na árvore. O [README](../../README.md) apresenta como preparar e operar o workspace. As [evidências e pendências](VERIFICACAO.md) registram o que foi possível conferir.

## Retomada

1. Detalhar o primeiro recorte do ENG-003 no backlog. A proposta inicial cobre, no domínio, a seleção de vestimentas e a prevenção de inclusão duplicada no cenário U01 (PRJ-02, CAT-01 e LIS-03).
2. Antes da integração gráfica de produção, alinhar as referências à ordem de editores priorizada e tratar D07/D02/D03 no desenho do conector.

A fundação segue com três runners, conforme autorizado pelo responsável. A verificação em Apple Silicon fica pendente de ambiente macOS ARM nativo antes de liberar para essa plataforma.

## Decisões em aberto

D01–D10 continuam abertas na [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt), seção “Decisões que exigem revisão humana”. A arquitetura detalhada, enquadramento IPC, esquema e durabilidade, configuração de renderização/desempenho, servidor/pagamentos, autorização e cadeia de atualização seguem as pendências do [registro tecnológico §12](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt). O provedor e a matriz para CI constam como proposta na [ADR-0001](../adr/0001-ambiente-de-verificacao.md).
