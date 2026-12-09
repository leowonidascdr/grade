# Estado do Grade

- Raiz — `/home/leonidas/Projetos/autodraw/Grade`
- Marco 0, tarefa [ENG-001](BACKLOG.md), concluído com aceite do responsável em 9 de dezembro de 2026. A fundação foi integrada pelo PR #1 em `bdaf794` e o registro de aceite foi integrado pelo PR #4 em `3768725`, ambos com CI aprovada em `main`. A proteção de `main` está indisponível no plano atual do remoto privado. O responsável confirmou integração somente por PR, com revisão humana e CI verde. [Evidências e aceite](VERIFICACAO.md#retomada-do-aceite-da-fundação).
- Marco 1, tarefa [ENG-002](BACKLOG.md#eng-002--prova-de-integração-com-tracedraw), concluída no escopo da prova. O [PR #2](https://github.com/leowonidascdr/grade/pull/2) foi integrado em `main` no commit `85f469f`, com [CI pós-merge aprovada](https://github.com/leowonidascdr/grade/actions/runs/48080444868). O responsável priorizou TraceDraw no Linux e deixou CorelDRAW para um incremento posterior no Windows.
- Marco 2, primeiro recorte do ENG-003 — concluído no escopo de domínio, com revisão humana confirmada. O catálogo em memória, a seleção de vestimentas no rascunho e a prevenção de inclusão duplicada foram integrados pelo PR #5 em `4d04a7d`, com CI aprovada e oito testes locais aprovados. [Cartão](BACKLOG.md#eng-003--primeiro-recorte-de-domínio-de-u01) · [Evidências](VERIFICACAO.md#eng-003--primeiro-recorte-de-domínio-de-u01).
- Marco 2, consulta de catálogo em U02 — em revisão local na branch `feat/eng-003-u02-busca`, a partir de `43da505`. A busca agrupa as vestimentas pelos ancestrais e ignora caixa e acentos. [Cartão](BACKLOG.md#eng-003--consulta-de-catálogo-em-u02) · [Evidências](VERIFICACAO.md#eng-003--consulta-de-catálogo-em-u02).
- A `main` inclui também a validação de quantidade de LIS-01 e o plugin de prova TraceDraw isolado do workspace Rust. [Testes de LIS-01](../../crates/grade-core/tests/quantity.rs) · [Roteiro do plugin](../../connectors/tracedraw/eng-002/README.md).

Os [originais, transcrições e hashes](../especificacoes/MANIFESTO.md) estão na árvore. A preparação e a operação do workspace constam em [AMBIENTE.md](AMBIENTE.md) e [FLUXO.md](FLUXO.md). As [evidências e pendências](VERIFICACAO.md) registram o que foi possível conferir.

## Retomada

1. Submeter a consulta de U02 à revisão humana e à CI. O cadastro contextual de CAT-04, o aceite de interface e o comportamento salvo permanecem nos recortes correspondentes.
2. Antes da integração gráfica de produção, alinhar as referências à ordem de editores priorizada e tratar D07/D02/D03 no desenho do conector.

A fundação segue com três runners, conforme autorizado pelo responsável. A verificação em Apple Silicon fica pendente de ambiente macOS ARM nativo antes de liberar para essa plataforma.

## Decisões em aberto

D01–D10 continuam abertas na [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt), seção “Decisões que exigem revisão humana”. A arquitetura detalhada, enquadramento IPC, esquema e durabilidade, configuração de renderização/desempenho, servidor/pagamentos, autorização e cadeia de atualização seguem as pendências do [registro tecnológico §12](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt). O provedor e a matriz para CI constam como proposta na [ADR-0001](../adr/0001-ambiente-de-verificacao.md).
