# Estado do Grade

- Raiz — `/home/leonidas/Projetos/autodraw/Grade`
- Marco 0, tarefa [ENG-001](BACKLOG.md), concluído com aceite do responsável em 9 de dezembro de 2026. A fundação foi integrada pelo PR #1 em `bdaf794` e o registro de aceite foi integrado pelo PR #4 em `3768725`, ambos com CI aprovada em `main`. A proteção de `main` está indisponível no plano atual do remoto privado. O responsável confirmou integração somente por PR, com revisão humana e CI verde. [Evidências e aceite](VERIFICACAO.md#retomada-do-aceite-da-fundação).
- Marco 1, tarefa [ENG-002](BACKLOG.md#eng-002--prova-de-integração-com-tracedraw), concluída no escopo da prova. O [PR #2](https://github.com/leowonidascdr/grade/pull/2) foi integrado em `main` no commit `85f469f`, com [CI pós-merge aprovada](https://github.com/leowonidascdr/grade/actions/runs/48080444868). O responsável priorizou TraceDraw no Linux e deixou CorelDRAW para um incremento posterior no Windows.
- Marco 2, primeiro recorte do ENG-003 — concluído no escopo de domínio, com revisão humana confirmada. O catálogo em memória, a seleção de vestimentas no rascunho e a prevenção de inclusão duplicada foram integrados pelo PR #5 em `4d04a7d`, com CI aprovada e oito testes locais aprovados. [Cartão](BACKLOG.md#eng-003--primeiro-recorte-de-domínio-de-u01) · [Evidências](VERIFICACAO.md#eng-003--primeiro-recorte-de-domínio-de-u01).
- Marco 2, consulta de catálogo em U02 — integrada pelo PR #7 em `ec8f3e2`, com CI pós-merge aprovada. A busca preserva os ancestrais e ignora caixa e acentos. O registro da revisão humana do diff final segue pendente. [Cartão](BACKLOG.md#eng-003--consulta-de-catálogo-em-u02) · [CI em main](https://github.com/leowonidascdr/grade/actions/runs/48295946638).
- Remoto público por decisão do responsável em 9 de dezembro de 2026. O PR #8 retirou o README da raiz em `c9fe964` e a CI de `main` passou. [PR #8](https://github.com/leowonidascdr/grade/pull/8) · [CI em main](https://github.com/leowonidascdr/grade/actions/runs/48302337005).
- Piloto desktop local de U01 e U02 — disponível em ensaio na branch `feat/eng-003-gui-piloto` (`48ed6c7`), com integração bloqueada por advisories `unmaintained` em dependências transitivas do Slint.
- Marco 3, desenho ENG-004 — a proposta inicial da ADR-0002 (`docs/eng-004-tracedraw`, commit `f85fa31`, baseada em `tracedraw --mcp`) foi rejeitada pelo responsável em 11 de dezembro de 2026. A versão revisada (v2), em revisão na branch `docs/eng-004-adr-0002-rust`, propõe um worker Rust headless ligado aos crates TraceDraw, com confronto integral dos documentos oficiais, plano de homologação e papéis opcionais de MCP, CLI e IA local. [ADR-0002 revisada](../adr/0002-integracao-producao-tracedraw.md) · [Evidências](VERIFICACAO.md#eng-004--revisão-da-adr-0002-com-investigação-técnica-do-tracedraw).
- A `main` inclui também a validação de quantidade de LIS-01 e o plugin de prova TraceDraw isolado do workspace Rust. [Testes de LIS-01](../../crates/grade-core/tests/quantity.rs) · [Roteiro do plugin](../../connectors/tracedraw/eng-002/README.md).

Os [originais, transcrições e hashes](../especificacoes/MANIFESTO.md) estão na árvore. A preparação e a operação do workspace constam em [AMBIENTE.md](AMBIENTE.md) e [FLUXO.md](FLUXO.md). As [evidências e pendências](VERIFICACAO.md) registram o que foi possível conferir.

## Retomada

1. Revisar e decidir sobre a [ADR-0002 revisada](../adr/0002-integracao-producao-tracedraw.md) e suas pré-condições de governança (alinhamento documental de prioridade e `§4`, política `deny.toml` para crates TraceDraw e `ttf-parser`, telemetria de RAM e autorização comercial) antes de iniciar o spike de leitura da Fase 1.
2. No marco 2, manter separados o registro da revisão de U02 (PR #7), a resolução dos advisories do piloto Slint (`feat/eng-003-gui-piloto`), o cadastro contextual de CAT-04 e a persistência.

A fundação segue com três runners, conforme autorizado pelo responsável. A verificação em Apple Silicon fica pendente de ambiente macOS ARM nativo antes de liberar para essa plataforma.

## Decisões em aberto

D01–D10 continuam abertas na [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt), seção “Decisões que exigem revisão humana”. A arquitetura detalhada, enquadramento IPC, esquema e durabilidade, configuração de renderização/desempenho, servidor/pagamentos, autorização e cadeia de atualização seguem as pendências do [registro tecnológico §12](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt). O provedor e a matriz para CI constam como proposta na [ADR-0001](../adr/0001-ambiente-de-verificacao.md).
