# Backlog oficial local

A fila segue a redução de risco das [Diretrizes de engenharia §13](../especificacoes/MANIFESTO.md). Os cartões de marco serão detalhados em incrementos pequenos quando cumprirem a [Definition of Ready](FLUXO.md).
## ENG-001 — Manutenção da matriz de CI (2026-12-15)

- Alteração aprovada pelo responsável no PR #16 (`2389b72`), conforme diretrizes §9. Em PR para `main` e push em `main`, exigir os cinco gates em Ubuntu e Windows, sem agendar macOS.
- Risco de regressões específicas em Mac até a homologação nativa. Para reverter, restaurar a matriz anterior sob revisão. [Evidências](VERIFICACAO.md#eng-001--matriz-de-ci).


## ENG-001 — Fundação

- Tipo — engenharia. Prioridade — marco 0.
- Estado — Concluída. Integrada no PR #1 com CI aprovada no PR e em `main`. Cinco gates locais aprovados. O responsável aceitou a fundação em 9 de dezembro de 2026 e confirmou integração somente por PR, com revisão humana e CI verde, enquanto o plano do remoto privado não oferecer proteção de `main`. O registro do aceite foi integrado pelo PR #4 em `3768725`, com CI aprovada em `main`. [Evidências e aceite](VERIFICACAO.md#retomada-do-aceite-da-fundação).
- Vínculos — roteiro §§2–11, diretrizes §§7–9 e §13, LIS-01 (quantidade positiva), [ADR-0001 proposta](../adr/0001-ambiente-de-verificacao.md).
- Escopo — referências fiéis, Git, documentação operacional, Cargo Workspace, regra mínima com teste, verificação local e CI.
- Fora do escopo — interface, importação, banco, licenciamento, conectores, empacotamento e decisões D01–D10.
- Dependências — Rust, componentes e cargo-deny disponíveis, identidade Git do responsável e, para o aceite remoto, provedor e repositório privado autorizados.
- Dado o workspace em ambiente preparado, quando rodar o verificador, então seus cinco gates devem passar. Dado um gate com falha, quando rodar o mesmo comando, então o processo deve propagar o erro. Dado um campo com quantidade inteira positiva, a validação devolve o valor. Zero e dados inválidos geram erro.
- Verificação — [checklist do roteiro §10 e evidências](VERIFICACAO.md), incluindo Red/Green, CI no commit e revisão humana.
- Risco e reversão — manter toda a preparação dentro da pasta nova. Caso necessário, isolar o diretório da fundação ou reverter o commit inicial sob revisão, preservando as referências de origem.

## ENG-002 — Prova de integração com TraceDraw

- Tipo — investigação. Prioridade — marco 1. Estado — Concluído no escopo da prova. Revisão local e ensaio manual confirmados pelo responsável. O [PR #2](https://github.com/leowonidascdr/grade/pull/2) foi integrado em `main` no commit `85f469f`, com [CI pós-merge aprovada](https://github.com/leowonidascdr/grade/actions/runs/48080444868).
- Vínculos — PLG-01/02, MOD-03/04, D07/D02/D03 e [Diretrizes de engenharia §13](../especificacoes/MANIFESTO.md). A [ADR-0001](../adr/0001-ambiente-de-verificacao.md) fornece o contexto de verificação da base.
- Direção do responsável em 8 de dezembro de 2026 — antecipar TraceDraw no Linux e retomar CorelDRAW em Windows posteriormente. A ordem original ainda consta em PLG-01, no registro tecnológico §1 e nas diretrizes §13. Alinhar essas referências com o responsável antes de aplicar a ordem à produção.
- Objetivo — consultar versão e capacidades por IPC local, inspecionar documento, página, camada, seleção e limites, e executar uma duplicação real em cópia sintética. Usar um plugin JavaScript carregado pelo editor e exercitar o mesmo comando pelo MCP local em modo sem janela.
- Aceite — dada uma cópia sintética e a amostra selecionada, duplicar 45 mm à direita, conferir os limites, o ID distinto e a amostra original intacta, desfazer em uma etapa e verificar o hash do mestre. Título diferente, falta de seleção, repetição, centro ou dimensões divergentes e capacidade indisponível devem produzir erro antes de alterar o desenho.
- Dependências — fundação integrada por PR #1 com CI verde em `bdaf794`. Revisão formal e proteção da `main` seguem no registro do ENG-001. Para a prova, TraceDraw instalado com plugins JavaScript e as ferramentas MCP listadas no [roteiro](../../connectors/tracedraw/eng-002/README.md).
- Risco e reversão — usar SVG sintético, cópia isolada e perfil descartável. Desfazer ou fechar a cópia e remover o plugin do perfil de ensaio. A operação não grava arquivos.
- Limite — resolução definitiva de identidade, coordenadas e contrato, qualquer operação comercial, autorização comercial, homologação multiplataforma e implementação para CorelDRAW ficam em incrementos posteriores. [Evidências](VERIFICACAO.md#eng-002--prova-de-integração-com-tracedraw).

## ENG-003 — Primeiro recorte de domínio de U01

- Estado — Concluído no escopo de domínio. O responsável confirmou a revisão humana do diff final `0427f12`. O recorte foi integrado em `main` pelo PR #5 no commit `4d04a7d`. Os cinco gates locais e a CI do PR e de `main` passaram. [Evidências](VERIFICACAO.md#eng-003--primeiro-recorte-de-domínio-de-u01).
- Vínculos — PRJ-02, CAT-01 e LIS-03 no cenário U01 da [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt). O recorte usa identidades de vestimenta fornecidas pelo catálogo em memória. Persistência e reconciliação de importação ficam nos recortes que dependem de D01/D06.
- Objetivo e aceite — dado um catálogo sintético com Camisa esportiva e Calção, selecionar ambas no rascunho, remover a primeira e confirmar um projeto contendo apenas Calção. A seção Esportiva continua no mesmo catálogo. Adicionar Camisa ao projeto uma vez e recusar nova inclusão sem alteração da seleção.
- Casos negativos e limites — nome vazio mantém o rascunho para correção, seleção vazia é válida, uma vestimenta ausente do catálogo é recusada e alternar uma seleção afeta apenas a vestimenta escolhida. O catálogo fica disponível antes e depois da confirmação.
- Escopo — leitura do catálogo e seleção no núcleo Rust. Interface, persistência, edição do catálogo, campos opcionais, registros por vestimenta e retirada após confirmação ficam para outros recortes.
- Teste e reversão — testes de domínio com dados sintéticos e verificador oficial. Alterações em memória, sem migração ou efeitos externos. Reverter pelo commit do recorte em PR, se necessário.

## ENG-003 — Consulta de catálogo em U02

- Estado — Verificação/aceite. O PR #7 integrou a consulta em `ec8f3e2`. Os testes do recorte, os cinco gates locais e a CI pós-merge passaram. O registro da revisão humana do diff final segue pendente. [Evidências](VERIFICACAO.md#eng-003--consulta-de-catálogo-em-u02) · [CI em main](https://github.com/leowonidascdr/grade/actions/runs/48295946638).
- Vínculos — CAT-02 e CAT-03 no cenário U02 da [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt). A consulta reaproveita o catálogo em memória de U01.
- Objetivo e aceite — dada a seção Parte Superior com Camisa esportiva, Regata e Top, uma consulta vazia reúne as três vestimentas sob um único pai. Buscar `top` mantém Esportiva e Parte Superior uma vez cada e retorna a vestimenta correspondente. Vários termos podem combinar o nome da vestimenta com a seção e seus ancestrais em qualquer ordem, ignorando caixa e acentos.
- Casos negativos e limites — termo sem correspondência produz resultado vazio, ramos homônimos mantêm suas identidades, e a consulta de um ramo mais profundo preserva todos os ancestrais. A consulta mantém a ordem e os nomes do catálogo de origem. A navegação por nível continua acessando os filhos imediatos, inclusive as seções vazias.
- Escopo — leitura e busca no núcleo Rust. O cadastro de seções e vestimentas (CAT-04), os atalhos e a seleção na interface, e a persistência ficam para outros recortes.
- Dependência — `unicode-normalization` usa a decomposição canônica para tratar acentos compostos e decompostos na busca. O lockfile fixa a versão `0.1.25` e suas duas transitivas. [API da versão adotada](https://docs.rs/unicode-normalization/0.1.25/unicode_normalization/).
- Teste e reversão — testes de domínio com catálogo sintético e verificador oficial. Alteração de consulta sem gravação de dados. Reverter pelo commit do recorte em PR, se necessário.

## ENG-003 — Gestão de catálogo (CAT-04 a CAT-07)

- Estado — Em revisão local na branch `feat/eng-003-catalogo-gestao` (base `main` `cc6658a`). Testes de domínio (22 em `grade-core`, 44 no workspace) e os cinco gates locais passaram; pendentes revisão humana e CI remota. [Evidências](VERIFICACAO.md#eng-003--gestão-de-catálogo-cat-04-a-cat-07).
- Vínculos — CAT-02, CAT-04, CAT-05, CAT-06, CAT-07 e LIS-03 nos cenários U02, U03 e U04 da [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt).
- Objetivo e aceite — criar seções na raiz ou em subseções e vestimentas (sempre com pai e grupo `Padrão` com `PP, P, M, G, GG`); validar nomes, duplicatas por tipo/pai, ícones Lucide e imagens PNG/JPEG/WebP até 400 KB; editar e mover em rascunhos reversíveis sem ciclos nem colisões, mantendo identidade e descendentes; exigir confirmação explícita antes de excluir definitivamente, bloqueando seção com filhos, vestimenta em uso em projeto e última vestimenta.
- Escopo — regras de domínio em memória no `grade-core`, sem novas dependências. Interface gráfica e persistência em disco (`D01`) ficam em recortes separados; `CAT-08` (grupos legados) foi formalmente dispensado por solicitação do responsável em 15/12/2026.
- Teste e reversão — TDD Red/Green em [catalog_management.rs](../../crates/grade-core/tests/catalog_management.rs), regressão em U01/U02 e gates oficiais. Alteração em memória, reversível de forma limpa pelo PR da branch.

## ENG-003 — Grupos, tamanhos, medidas e demanda (TAM-01–04 e MED-01–04)

- Estado — Em revisão local na branch `feat/eng-003-tamanhos-medidas` (empilhada sobre `feat/eng-003-catalogo-gestao` `d18eee9`). Testes de domínio (27 em `grade-core`, 49 no workspace) e os cinco gates locais passaram; pendentes revisão humana e CI remota. [Evidências](VERIFICACAO.md#eng-003--grupos-tamanhos-medidas-e-demanda-tam-0104-e-med-0104).
- Vínculos — TAM-01–04 e MED-01–04 nos cenários U06 e U07 da [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt).
- Objetivo e aceite — criar, renomear, mover e excluir grupos por vestimenta; cadastrar, renomear e excluir tamanhos; cadastrar dimensões extras além de `Largura` e `Altura`; informar medidas físicas (`cm`/`mm`) ou percentuais da referência (`50 cm × 110% = 55 cm / 550 mm`), bloquear percentual na referência e exclusão da base em uso, sinalizar `"Aguardando base"` sem substituir por zero, revisar e invalidar dependentes ao trocar referência; inferir demanda contextual (linhas e quantidades separadas) e consultar medidas resolvidas para graduação.
- Escopo — regras puras em memória no `grade-core`, sem novas dependências. Interface gráfica, importação de arquivos (`IMP-01–03`), registros editáveis (`LIS-01–04`) e persistência (`D01`) ficam em recortes próprios.
- Teste e reversão — TDD Red/Green em [sizing_and_measurements.rs](../../crates/grade-core/tests/sizing_and_measurements.rs), regressão completa e gates oficiais. Alteração em memória, reversível de forma limpa pela branch.

## ENG-003 — Lista de personalizações, variações e importação (LIS-01–04 e IMP-01–03)

- Estado — Em revisão local na branch `feat/eng-003-lista-importacao` (empilhada sobre `feat/eng-003-tamanhos-medidas` `dba9f8f`). Testes de domínio (32 em `grade-core`, 54 no workspace) e os cinco gates locais passaram; pendentes revisão humana e CI remota. [Evidências](VERIFICACAO.md#eng-003--lista-de-personalizações-variações-e-importação-lis-0104-e-imp-0103).
- Vínculos — LIS-01–04 e IMP-01–03 nos cenários U04, U05, U07 e aceite G da [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt).
- Objetivo e aceite — adicionar e editar registros por vestimenta com grupo/tamanho contextuais, número textual (`"07"`), variações por vestimenta do projeto (`Raglan`), retirada de vestimenta mantendo registros para associação em conjunto; importar CSV e planilhas multi-aba com sugestões de mapeamento, exigência de `Tamanho`, preservação de zeros à esquerda e decisão explícita (`Acrescentar`, `Substituir`, `Cancelar`) diante de lista já preenchida.
- Escopo — regras puras em memória e parser CSV no `grade-core`, sem novas dependências. Adaptador de leitura binária `.xlsx`, `IMP-04` (`D06`), interface e persistência (`D01`) ficam em recortes próprios.
- Teste e reversão — TDD Red/Green em [records_and_import.rs](../../crates/grade-core/tests/records_and_import.rs), regressão completa e gates oficiais. Alteração em memória, reversível de forma limpa pela branch.

## ENG-003 — Projetos, planilhas e cadastros

- Estado — Em revisão local na branch `feat/eng-003-projetos-planilhas`, empilhada sobre `502949c` para aproveitar a lista e o mapeamento do recorte anterior. [Verificação local](VERIFICACAO.md#eng-003--projetos-planilhas-e-cadastros).
- Aceite — PRJ-01–04, leitura XLSX de IMP-01–03 e recorte de IMP-04. Reabrir e renomear sem perder contexto, liberar a navegação técnica ao informar tamanho, voltar à origem de cada pendência, escolher aba e revisar mapeamentos e suspeitas antes de importar.
- Dispensa registrada (`CAT-08`) — Por solicitação expressa do responsável pelo produto em 15 de dezembro de 2026, o código e os testes de grupos legados (`CAT-08` / “Sem vestimenta (revisar)”) foram removidos e o requisito foi dispensado. Motivo: o Grade ainda não foi lançado e parte do zero sem dados antigos de protótipo a migrar, evitando código sem uso e futuras telas/persistência desnecessárias. **Não reimplementar `CAT-08` sem nova autorização explícita do responsável.**
- Limites — Núcleo em memória. Persistência entre sessões (D01), política definitiva de reconciliação e campos extras (D06), interface e aprovação de produção permanecem em aberto.
- Reversão — Retomar a branch de lista e importação. O recorte não migra arquivos existentes.

## ENG-004 — Tolerâncias geométricas de D03

- Integrada pelo PR #22 em `17e9a27` (commit revisado `5178048`), com revisão humana e CI aprovada em Ubuntu e Windows. COB-01–04, ARE-02, ELE-01–02, VAL-01, aceites C–E, D03 (revisão funcional 1.4), ADR-0002 v2.
- Homologação pelo responsável em 15/12/2026: dimensões vetoriais (molde, arte-base e elementos protegidos) ±0,01 mm; posicionamento, alinhamento e referência de sangria ±0,05 mm por eixo; nenhuma insuficiência real de cobertura permitida (mesmo com posição dentro do limite); prévia rasterizada até 1 pixel por borda sem relaxar o vetor.
- Implementação verificada — constantes e validações puras de geometria vetorial e de borda rasterizada (estruturalmente separadas) em `grade-core`, validação automática pós-`apply_plan` e de calibração/bordas rasterizadas em `grade-connector-tracedraw`, e preservação do UID do molde recortado em `ClipToMold`, sem alterar o contrato IPC nem dependências.
- Fora do escopo — rotação (adiada pelo responsável), homologação de impressão física, equivalência entre outros editores e autorização comercial (bloco próprio de licenciamento). Reversão pela retirada do commit/PR desta branch sem migração. [Evidências](VERIFICACAO.md#eng-004--tolerâncias-geométricas-de-d03).

## ENG-004 — Fechamento das validações do Marco 3

- Integrado pelo PR #23 em `5bb3526` (commit revisado `3300b35`), com revisão humana e CI aprovada em Ubuntu e Windows ([PR](https://github.com/leowonidascdr/grade/actions/runs/49842082474) e [main](https://github.com/leowonidascdr/grade/actions/runs/50261278172)). VAL-01–03, MOD-04, ARE-01–04, ELE-03–04, GEO-01, GEO-02 e GEO-04, aceites F, M e O.
- Aceite — A aprovação de prévia só vale para o estado exato renderizado (registro, tamanho, catálogo, modelo, layout, áreas, regras, mestre e vínculos). Qualquer mudança nesse escopo invalida somente a peça e o registro afetados, e só uma nova prévia aprovada restaura a aprovação. Prévia obsoleta não pode ser aprovada. Texto com aviso ou ajuste exige aceite explícito e coerente com a regra vigente. Frente em retângulo e costas em molde pronto são acompanhadas sob a mesma unidade. Áreas inteligentes calibradas inserem o vetor em dois tamanhos e recusam preenchimento com recorte, medida exata acima do espaço útil, fundo anexado a área e grupos aninhados com dupla transformação.
- Limites — Aprovação local e em memória. Não verifica perfil de saída (SAI-01), não autoriza produção (VAL-04) e não persiste entre sessões (D01). Recorte retangular de `Fill` em área inteligente permanece recusado explicitamente. Fidelidade gráfica de D05 e lotes seguem em cartões próprios.
- Reversão — Retirar o commit/PR da branch, sem migração e sem alteração do contrato IPC ou das dependências. [Evidências](VERIFICACAO.md#eng-004--fechamento-das-validações-do-marco-3).

## ENG-004 — Prévia de cobertura e recorte

- Integrada pelo PR #20 em `ef8ec01`, com revisão humana e CI aprovadas. D03 aprovada no escopo demonstrado, com rotação e tolerâncias pendentes. VAL-01, COB-01–04, ELE-01–02 e aceites C, D e E. Uma página nativa com fundo e molde identificados. Reutilizar cálculos físicos do núcleo e operações verificadas do conector.
- Aceite — Conferir 500 × 700 para 580 × 840 mm, sangrias distintas, alinhamento inferior, proteção individual e amostras internas e externas ao recorte. Recusar saída cortada inadvertidamente, ausência de molde e vínculo incompatível. Preservar mestre e estado editável.
- Limites — Ensaio da ADR-0002 v2, sem exportação, aprovação ou novo protocolo. Reverter adaptador e testes sem migração.

## ENG-004 — Prévia de personalização no TraceDraw

- Integrada pelo PR #19 em `1732296`, com revisão humana e CI aprovadas. VAL-01, ELE-03–04, PLG-02 e D05. Ensaio da ADR-0002 v2 com uma peça em documento nativo de página única no tamanho final, campos identificados por UID e tipografia do mestre.
- Aceite — Renderizar em PNG calibrado dois registros e repetir o primeiro sem contaminação. Conferir contexto de vestimenta, peça, grupo, tamanho, registro e variação. Recusar mestre divergente, tamanho incompatível, alvo inválido ou capacidade indisponível. Preservar mestre e cópia inicial.
- Limites — Não interpretar variação de cadastro como alteração automática da arte. Sem aprovação, exportação, GUI ou mudanças no contrato IPC. Reverter o adaptador e testes, sem migração.

## ENG-004 — Revisão local de texto por peça

- Integrado pelo PR #18 em `ebc7ec4`, com revisão humana e CI aprovadas. ELE-03–04, VAL-02–03, aceite H. Usar as políticas configuradas e métricas fornecidas ao núcleo.
- Aceite — Distinguir bloqueio, aviso e ajuste que exige prévia. Exigir decisão explícita no contexto da peça, registro e objeto. Nova medição começa sem decisão. D05 — Fonte ausente bloqueia até correção explícita e nova medição. Exigir texto editável e limpar variáveis vazias somente na cópia. Não aplicar personalização na operação exclusiva de adaptação.
- Limites — Dados sintéticos e ensaio de limpeza no TraceDraw, sem atestar renderização, persistir aprovação ou autorizar produção. Reversão pela retirada da revisão local e seus testes.

## ENG-003 — Persistência global de catálogo, modelos e configurações (D01, Incremento 1)

- Integrado pelo [PR #29](https://github.com/leowonidascdr/grade/pull/29) em `e2cd276` (commit revisado `2b9a733`), com revisão humana e CI aprovada em Ubuntu 24.04 e Windows 2022 ([PR](https://github.com/leowonidascdr/grade/actions/runs/50507901802) e [main](https://github.com/leowonidascdr/grade/actions/runs/50510111427)). D01, PRJ-01, CAT-01–07, TAM-01–04, MED-01–04, MOD-01 e [ADR-0003](../adr/0003-persistencia-local-d01.md).
- Aceite — Registrar a deliberação de `D01` (19/12/2026) na emenda funcional 1.5 e na ADR-0003; manter `grade-core` 100% puro com snapshot/restore validados de catálogo, grupos de tamanhos/medidas, peças/arte e biblioteca de modelos; salvar e reabrir integralmente em banco SQLite global (`crates/grade-store`, `WAL` + `synchronous=FULL` + `foreign_keys=ON` + `application_id` dedicado) as configurações do aplicativo, o catálogo completo (árvore de seções, vestimentas, ícones, imagens ≤ 400 KB, grupos, prefixo/sufixo, medidas físicas e percentuais), a biblioteca de modelos com retenção integral de todas as revisões (opção 1, numeração monotônica sem reutilização de versões removidas, verificação SHA-256 e bloqueio de exclusão enquanto houver projeto referenciando a revisão, reforçado por `ON DELETE RESTRICT`) e o registro global de projetos com renomeação livre preservando identidade estável e arquivo de banco; garantir backups consistentes via `VACUUM INTO` sem sobrescrita, migração atômica com backup automático pré-migração e rejeição segura de versões futuras (sem alterar bytes do arquivo), bancos estranhos, dados corrompidos, nomes reservados no Windows e symlinks/junctions NTFS.
- Dependências e fronteiras — Novo crate interno `crates/grade-store` (`#![forbid(unsafe_code)]`) reutilizando `rusqlite 0.44` (`bundled`), `serde 1`, `serde_json 1` e `sha2 0.11` já fixados em `Cargo.lock` (**zero novas dependências externas**); `grade-core` segue 100% puro e sem I/O; `deny.toml` e contrato IPC `0.3.0-phase3` inalterados.
- Limites — Banco individual por projeto (lista, variações, peças do projeto, aprovações e lotes do pedido) e fluxo completo de reapontamento verificado por conteúdo (`MOD-04`) seguem no Incremento 2; interface gráfica e autorização comercial (`VAL-04`/ENG-006) ficam em frentes próprias.
- Reversão — Retirar o commit/PR da branch (removendo `crates/grade-store`, a ADR-0003 e os métodos de snapshot/restore em `grade-core`), sem migração de dados de produção. [Evidências](VERIFICACAO.md#eng-003--persistência-global-de-catálogo-modelos-e-configurações-d01-incremento-1).

## ENG-003 — Persistência individual por projeto e reapontamento verificado de artes (D01, Incremento 2)

- Em revisão local na branch `feat/eng-003-persistencia-projetos` sobre `e2cd276`. D01, PRJ-01–04, LIS-01–04, MOD-01, MOD-04, VAL-01–03 e [ADR-0003](../adr/0003-persistencia-local-d01.md).
- Aceite — Persistir e reabrir cada projeto em banco SQLite individual nomeado pela identidade interna estável (`projects/<project_id>.sqlite`, `WAL` + `synchronous=FULL` + `foreign_keys=ON` + `application_id = "GRDP"`), preservando metadados, vestimentas selecionadas, variações, lista de produção (inclusive zeros à esquerda como `"07"` e campos `source_*` pendentes), artes/regras/vínculos por vestimenta, aprovações de prévia (`ApprovalBook` com `PreviewEvidence`, `RenderedPieceState`, decisões de texto e `FidelityReport`, mantendo detecção exata de alterações no catálogo entre sessões) e checkpoints de lote co-localizados (`batch_jobs`, `batch_units`, `batch_files`) capturados em conjunto por backups atômicos `VACUUM INTO`; permitir renomeação livre do projeto na interface (`PRJ-01`) sem mover nem renomear o arquivo `.sqlite` nem quebrar vínculos, modelos ou lotes; coordenar banco global e projetos em `WorkspaceStore` protegendo revisões de modelos em uso de forma fail-safe (`D01` opção 1) e bloqueando bancos trocados/ausentes ou exclusões sob symlink/arquivo em uso; e auditar/reapontar arquivos de arte-mestre em disco estritamente por assinatura SHA-256 real (`MOD-04`, decisão 19/12/2026), atualizando o caminho (e referências de graduação) com segurança quando o conteúdo é idêntico e recusando troca silenciosa quando o conteúdo diverge (mesmo com o mesmo nome em outra pasta), marcando `MasterStatus::Changed`, invalidando vínculos e aprovações e persistindo o bloqueio até confirmação explícita e nova prévia.
- Dependências e fronteiras — Reutiliza `grade-batch-store` interno e habilita a feature `float_roundtrip` do `serde_json 1` já fixado em `Cargo.lock` (**zero novas dependências externas**); `grade-core` segue 100% puro e sem I/O; `deny.toml` e contrato IPC `0.3.0-phase3` inalterados.
- Limites — Interface gráfica, empacotamento/instalador e autorização comercial (`VAL-04`/ENG-006) seguem em frentes próprias.
- Reversão — Retirar o commit/PR da branch, sem migração de dados de produção. [Evidências](VERIFICACAO.md#eng-003--persistência-individual-por-projeto-e-reapontamento-verificado-de-artes-d01-incremento-2).

## ENG-005 — Executor agnóstico de lotes e adaptador TraceDraw

- Integrado pelo [PR #28](https://github.com/leowonidascdr/grade/pull/28) em `c0870c5` (commits revisados `3df0626` e `3a1d000`), com revisão humana e CI aprovada em Ubuntu e Windows ([PR](https://github.com/leowonidascdr/grade/actions/runs/50481267151) e [main](https://github.com/leowonidascdr/grade/actions/runs/50483471671)). LOT-02, LOT-03, PLG-02, PLG-04, REC-01–04, VAL-01–04, SAI-01, D03, D05, D08, D09 e aceites `I`, `J`, `K` e `O`.
- Aceite — Executar lotes de produção por meio de um orquestrador agnóstico de editor (`crates/grade-batch-runner`, porta `PieceExecutor`, pronto para TraceDraw, CorelDRAW e Illustrator) integrado aos checkpoints SQLite (`grade-batch-store`); pré-reconciliar automaticamente antes de retomar (`REC-02`); exigir aprovações vigentes e consistência com a lista/peças planejadas (`VAL-01–03`); operar estritamente sobre cópia temporária isolada preservando o mestre intacto (`LOT-02`); validar estrutura/dimensões do artefato em staging e só promover uma unidade multi-peça quando todas as peças estiverem válidas (`REC-03`/`D09`); pausar/retomar e cancelar em ponto seguro sem duplicar confirmados (`REC-01`/`J`); suspender imediatamente em falha/queda indeterminada de sessão sem repetir exportação antes de reconciliar (`PLG-04`/`K`); reduzir tamanho de lote e reciclar sessão cooperativamente sob alerta de memória (inclusive no perfil `Performance`) e suspender em pressão crítica sem quotas rígidas (`LOT-03`/`D08`); exportar relatório CSV rastreável (`REC-04`); exercitar 300 unidades reais em lotes de 10 no TraceDraw (`I`), frente/costas mistas (`O`), bloqueio D05 e recusa do binário de produção sem autorização comercial (`VAL-04`).
- Decisão de formatos (19/12/2026) — Preserva o contrato IPC `0.3.0-phase3` neste incremento (PDF, PNG, SVG, CDR e TDRAW; JPEG recusado explicitamente no conector). Por deliberação do responsável, o contrato receberá futuramente **JPEG (experimental)** — preservando todo o laboratório atual até provas com cobertura de cores mais ampla — e **TIFF** em laboratório próprio posterior.
- Dependências e fronteiras — Novo crate interno `crates/grade-batch-runner` (dependendo apenas de `grade-core` e `grade-batch-store`, `#![forbid(unsafe_code)]`, zero novas dependências externas); `grade-core` segue 100% puro e sem I/O; `grade-connector-ipc` ganha apenas a função utilitária `verified_file_sha256` sem alterar `protocol.rs` nem `CONTRACT_VERSION`.
- Limites — Autorização comercial definitiva de servidor (`VAL-04`/ENG-006), fechamento dos limiares de `D08`/`D09` em arquivos pesados reais de cliente, extensão experimental de JPEG e TIFF no contrato IPC, sensores nativos de pressão de RAM fora do Linux, persistência geral de projetos (`D01`) e interface seguem fora deste recorte.
- Reversão — Retirar o commit/PR da branch (removendo `crates/grade-batch-runner`, `crates/grade-connector-tracedraw/src/batch.rs` e as extensões no núcleo/store), sem migração de dados de produção. [Evidências](VERIFICACAO.md#eng-005--executor-agnóstico-de-lotes-e-adaptador-tracedraw).

## ENG-005 — Checkpoints SQLite e reconciliação pós-queda

- Integrado pelo PR #27 em `c6259e6` (commit revisado `8c944db`). REC-02, REC-01, REC-03, D09 e aceites `J` e `K`.
- Aceite — Persistir o estado do lote, unidades e arquivos em SQLite durável (`WAL` + `synchronous=FULL` + `user_version = 1`) via adaptador hexagonal separado (`crates/grade-batch-store`) sem introduzir I/O ou SQLite no `grade-core`; manter arquivos confirmados íntegros sem reescrever nem duplicar após pausa, cancelamento ou reinício (`J`); recuperar com segurança quedas entre staging, validação, escrita final e commit SQLite (`K`); nunca sobrescrever saídas parciais/conflitantes ou inesperadas, sinalizando `NeedsReview` com evidência de staging preservada e reconciliação idempotente; nunca publicar arquivos staged em lote cancelado; bloquear symlinks/junctions NTFS inclusive sobre `.grade-staging`; e recalcular lotes pendentes somente após a reconciliação.
- Dependências e fronteiras — Novo crate interno `crates/grade-batch-store` reutilizando `rusqlite 0.44` (`bundled`, conforme registro tecnológico §6) e `sha2 0.11` já fixados em `Cargo.lock` (zero novas dependências externas, `deny.toml` e contrato IPC inalterados).
- Limites — Não executa o motor TraceDraw (`LOT-02`/`D08`, Incremento 3), não implementa persistência geral de projetos/catálogo (`D01`) nem autorização comercial (`VAL-04`).
- Reversão — Retirar o commit/PR da branch (removendo `crates/grade-batch-store` e a extensão de reconciliação de `grade-core::batch`), sem migração de dados de produção. [Evidências](VERIFICACAO.md#eng-005--checkpoints-sqlite-e-reconciliação-pós-queda).

## ENG-005 — Núcleo de saída, fila e estados de lote

- Integrado pelo [PR #26](https://github.com/leowonidascdr/grade/pull/26) em `8b4a57c` (commit revisado `9e17d62`), com revisão humana e CI aprovada em Ubuntu e Windows ([main](https://github.com/leowonidascdr/grade/actions/runs/50407175649)). SAI-01, LOT-01, LOT-03, REC-01, REC-03 e REC-04.
- Aceite — Configurar destino, formato suportado pelo plugin, organização de pastas, composição de nomes (preservando zeros à esquerda e sanitizando caracteres de travessia) e política de colisão (`Bloquear`, `Nome único` ou `Substituir com autorização` não vazia, sempre recusando colisão interna no mesmo lote); expandir registros pela quantidade em unidades rastreáveis separando contagem de unidades e de arquivos; pausar, retomar e cancelar somente em ponto seguro (cancelamento exige confirmação); impedir confirmação de unidade multi-peça com falha ou pendência parcial; isolar falhas com política configurável (`Continuar` ou `Suspender`) e reprocessar seletivamente apenas unidades falhas/pendentes sem tocar nas já confirmadas.
- Limites — Núcleo puro em memória no `grade-core`, sem novas dependências e sem I/O em disco ou editor. Persistência durável em SQLite e reconciliação pós-queda (`REC-02`/`D09`), executor real em cópia temporária no TraceDraw (`LOT-02`/`D08`) e autorização comercial (`VAL-04`) seguem nos incrementos seguintes.
- Reversão — Retirar o commit/PR da branch, sem migração e sem alteração do contrato IPC. [Evidências](VERIFICACAO.md#eng-005--núcleo-de-saída-fila-e-estados-de-lote).

## ENG-004 — Fidelidade gráfica de D05

- Integrado pelo [PR #24](https://github.com/leowonidascdr/grade/pull/24) em `e346175` (commit revisado `faa8128`), com revisão humana e CI aprovada em Ubuntu e Windows ([PR](https://github.com/leowonidascdr/grade/actions/runs/50380458989) e [main](https://github.com/leowonidascdr/grade/actions/runs/50385820520)). PLG-02, D05, VAL-01, VAL-03, aceite L e ADR-0002 v2.
- Aceite — Preservar cores e perfis ICC originais por padrão; exigir solicitação explícita com motivo e autorizações granulares para conversão de espaço de cor, descarte de perfil ICC, substituição de tinta spot/registro, achatamento de transparência ou descarte de overprint; bloquear perfil ICC corrompido e efeitos bitmap não preparados/obsoletos na prévia e na saída; sinalizar incompatibilidades de transparências, modos de mesclagem, isolamento de grupo, `BlendIf` e lentes por formato; limpar o estado de perfil CMYK ICC e isolar fontes embutidas entre documentos no mesmo worker; embutir o perfil CMYK ICC em PDF via PDF/X-4 sem achatar transparências nem converter cores; e manter a equivalência entre editores como `não verificada` sem tolerâncias homologadas em D05 (e `indisponível` quando faltar capacidade de recorte em um plugin).
- Limites — Sem tolerâncias visuais homologadas de D05, sem comparação executada contra CorelDRAW/Illustrator/RIP reais, sem persistência (D01), perfil de saída (SAI-01) ou autorização comercial (VAL-04). A inspeção de fidelidade da cópia confinada permanece no adaptador de biblioteca sem rasterização no host para não alterar o contrato IPC `0.3.0-phase3`; a migração dessa inspeção para dentro da resposta JSON-RPC do worker depende de decisão em D07.
- Reversão — Retirar o commit/PR da branch, sem migração, sem novas dependências e sem alteração do contrato IPC. [Evidências](VERIFICACAO.md#eng-004--fidelidade-gráfica-de-d05).

## ENG-004 — Pré-voo local da lista e das peças

- Integrado pelo PR #17 em `95621b6`, revisão humana e CI aprovadas no recorte local. VAL-02, recálculo de VAL-03, LIS-02 e GEO-01–02.
- Aceite — Em projeto sintético, separar linhas, unidades e peças físicas. Localizar quantidade inválida, tamanho pendente, falta de peça ou molde e falhas de preparação. Recalcular após correção. Bloquear lista vazia e estouro sem divulgar totais parciais como completos.
- Limites — Sem aprovação, editor, perfil de saída ou produção. A ausência de bloqueios locais não verifica esses itens. Reverter o recorte no núcleo e seus testes sem alterar dados.

## ENG-004 — Identificação por grupo

- Em revisão local em `feat/eng-004-identificacao-grupos`, sobre o recorte de graduação proporcional ainda sem commit.
- TAM-01–03, IMP-03–04, GEO-03. Configurar prefixo e sufixo por grupo, conciliar códigos da planilha, separar a graduação e herdar a identificação na preparação da peça.
- Aceite e reversão — [Evidências](VERIFICACAO.md#eng-004--identificação-por-grupo). Reverter apenas o recorte de identificação, mantendo as mudanças anteriores.

## ENG-004 — Graduação proporcional explícita

- Escopo autorizado em 15/12/2026 pelo responsável — GEO-03 por escala uniforme sobre molde vinculado, com cálculo por largura ou altura, edição de moldes selecionados ou de todos os cadastrados para a peça no grupo e identificação impressa por tamanho. Graduação regional continua fora deste recorte.
- Aceite — M de 500 × 700 mm gera G de 520 × 728 mm ao somar 2 cm à largura. Nenhuma regra permanente de progressão é criada. Alterações em lote são indivisíveis. Preservar proporção, vínculo de origem e sufixo da marca.
- Estado — Revisão local em `feat/eng-004-graduacao-proporcional`, sobre o bloco de moldes ainda sem commit. [Evidências](VERIFICACAO.md#eng-004--graduação-proporcional-explícita).

## ENG-004 — Moldes, geometria e personalização

- Estado — Em revisão local em `feat/eng-004-moldes-arte`, com as alterações ainda não integradas de projetos e planilhas. [Evidências](VERIFICACAO.md#eng-004--moldes-geometria-e-personalização).
- Escopo — MOD-01–04, GEO-01, GEO-02 e GEO-04, COB-01–04, ARE-01–04 e ELE-01–04 no núcleo. Biblioteca em memória, peças por vestimenta, demanda por grupo e tamanho, conferência de origem, cálculos e regras de composição.
- Aceite — Exercitar A e C–F com entradas sintéticas. Verificar versões isoladas, original alterado ou indisponível, excesso por lado, alinhamento, recorte côncavo, calibração, tamanho físico protegido e nome que excede o espaço disponível.
- Limites — GEO-03 foi ampliada pelo recorte proporcional acima. Execução e conferência no editor, persistência e homologação das decisões D01–05 seguem abertas.
- Reversão — Retirar as alterações deste recorte, preservando o bloco de projetos e planilhas e a dispensa de CAT-08.

## ENG-004 — Desenho da integração de produção com TraceDraw

- Tipo — arquitetura / investigação. Prioridade — marco 3.
- Estado — Fase 4 em andamento. Suspensão após falha, perfil econômico do worker e [ensaio local de recuperação JPEG com SQLite](VERIFICACAO.md) aguardam revisão. O ensaio por IPC já reconcilia PDFs e bloqueia resultados incertos. Revisar a política de autorização, o confinamento, o planejamento do lote e os ensaios do TurboJPEG embutido. Primeiro CDR medido em três resoluções com cache por faixa, incluindo 500 peças a 300 DPI em uma e duas faixas, comparação de cor RGB (papel, BPC, codificador e provas com e sem ICC sRGB), calibração de fundos fotográficos de baixa compressibilidade com base adaptativa RGB (`DeflateRgb`/`RawRgb` + limpeza de cache) e seleção automática de paralelismo (`--stream auto`) no laboratório. Avaliar em mais modelos reais de clientes (inclusive CDR fotográfico híbrido e RIP real) antes de promover do laboratório ao worker de produção. Foram exercitados escrita parcial, SIGKILL e colisão de destino. Revisar publicação e retomada em grupos, validar efeitos e fontes em mais modelos e integrar o adaptador comercial ao fluxo de produção. Fase 3 integrada pelo [PR #12](https://github.com/leowonidascdr/grade/pull/12) em `cc6658a`, com [CI pós-merge](https://github.com/leowonidascdr/grade/actions/runs/49291615679) aprovada em Ubuntu 24.04, Windows 2022 e macOS 15 Intel. A proposta inicial baseada em `tracedraw --mcp` (`docs/eng-004-tracedraw`, commit `f85fa31`) foi rejeitada em 2026-12-11; pela Deliberação Oficial de 2026-12-11, a [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md) foi **aceita para desenvolvimento experimental e homologação** (não para produção).
- Vínculos — PLG-01–04, MOD-03–04, GEO-01–04, COB-01–04, ARE-01–04, ELE-01–04, VAL-01–04, SAI-01, LOT-01–03, REC-01–04; aceites A, C–F, H–O (e delimitação de U01–U07, B e G); decisões D01–D10; [Registro tecnológico §§1–12](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt); [ADR-0001](../adr/0001-ambiente-de-verificacao.md).
- Escopo concluído até a Fase 3 — contrato universal `0.3.0-phase3`, telemetria agnóstica separada de RAM/CPU (`grade-connector-ipc::telemetry` com metas `100 MiB` repouso / `300 MiB` operação do orquestrador, alerta consolidado `500 MiB` sem ocultar picos do worker, `AdaptiveAction`, proibição explícita de quotas rígidas de encerramento e `LatencyStats`), sonda de transporte `ping` e harness reproduzível `examples/phase3_benchmark.rs` executado em build `release` (`28,0 MiB`, cold/warm `>=10` repetições em fixtures pequeno/médio/grande e lote de `320` unidades personalizadas — aceite `I`), preservando `grade-core`, `docs/referencias/`, `Cargo.lock` e `deny.toml` sem novas dependências externas nem exceções.
- Próximas etapas e pré-condições — execução da **Fase 4** (injeção de falhas pré/pós-mutação e staging, autorização comercial em duas camadas no núcleo e no worker com controle monotônico e proteção anti-replay, cancelamento cooperativo e reconciliação pós-queda) e **Fase 5** (homologação multiplataforma incluindo máquina de referência `8 GB RAM`, Windows/macOS, Apple Silicon nativo, CorelDRAW real para `.cdr`, SBOM `cargo-about`, assinatura/notarização e revisão jurídica) e encerramento das decisões abertas `D01–D10` antes de qualquer liberação comercial.
- Verificação e reversão — TDD Red/Green, 37 testes do workspace (`--locked`), benchmarks `release` documentados em [VERIFICACAO.md](VERIFICACAO.md#eng-004--fase-3-benchmarks-controlados-em-release-e-telemetria-separada-de-ram), `sh scripts/verify.sh` e `cargo-deny` nos 4 alvos homologados. O contrato universal `grade-connector-ipc` preserva reversão limpa sem tocar `grade-core`. [Evidências da Fase 3](VERIFICACAO.md#eng-004--fase-3-benchmarks-controlados-em-release-e-telemetria-separada-de-ram) · [Evidências da Fase 2](VERIFICACAO.md#eng-004--fase-2-spike-de-equivalência-funcional-e-tipográfica).

## UI-01 — Fundação Visual: `tokens.slint`, Temas (Sistema/Claro/Escuro), Shell e `AboutSlint`

- Tipo — funcionalidade (interface desktop Slint). Prioridade — marco 0 (1.º cartão da fila oficial de UI).
- Estado — Concluído. Integrado pelo [PR #31](https://github.com/leowonidascdr/grade/pull/31) em `c68c15d` (commit revisado `21e454f`, árvore idêntica à revisada), com revisão humana visual e de diff e CI aprovada em Ubuntu 24.04 e Windows 2022 ([PR](https://github.com/leowonidascdr/grade/actions/runs/50618938371) e [main](https://github.com/leowonidascdr/grade/actions/runs/50622054411)).
- Vínculos — [Especificação de Interface, UX e Design System (Slint) §§2–3, §7 e §8](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt), [Decisões tecnológicas §§1, 3.1 e 9](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt), [Manifesto](../especificacoes/MANIFESTO.md) (deliberação 20/12/2026) e PRJ-03 (bloqueio explicável das etapas 2–4).
- Escopo — novo crate `crates/grade-ui-slint` (`slint = "=1.19.1"` com `backend-winit`, `renderer-femtovg` para GPU OpenGL/GLES em Rust puro e `renderer-software` para fallback CPU, mais `fontique = "=0.12.0"` com `fontconfig-dlopen` no Linux); `ui/tokens.slint` (escala Zinc Claro/Escuro, `ThemeMode`, `MotionProfile`, `Palette.color-scheme`), primitivas base (`GButton`, `GSegmentedThree`, `GDrawer`), Shell Global (`SideRail` 64px, `TopBar` com 4 macroetapas e cadeado explicável `PRJ-03`, `StatusIsland` 32px listando TraceDraw como editor prioritário, `GAboutDialog` com `AboutSlint` legível nas 6 combinações SO × Tema), atalhos globais (`Tab`, `Shift+Tab`, `Enter`, `Space`, `Esc`, `Ctrl+Shift+P`, `Ctrl+1..4`, setas em abas segmentadas e captura/aprisionamento de foco no modal) e exceções aprovadas em `deny.toml` (Royalty-free 2.0, transitivas permissivas e 5 advisories `unmaintained` sem CVE nem `unsound`). Inclui o registro oficial do quarto documento de referência em `docs/especificacoes/` e o descarte definitivo da interface web temporária.
- Fora do escopo — persistência real de projetos (`UI-03`), conexão/simulação de editor (`UI-02`), importação/lista (`UI-05`/`UI-06`), catálogo (`UI-04`), medidas (`UI-07`), peças/conferência/produção (`UI-08`–`UI-14`), licenciamento real (`UI-15`) e grupos legados (`CAT-08`, dispensados em 15/12/2026).
- Verificação — testes automatizados headless (`crates/grade-ui-slint/tests/ui_01_foundation.rs`), paridade em renderizador real por software em `1280x720` e `1920x1080` cobrindo todas as 6 combinações SO × Tema e contraste do `AboutSlint` (`crates/grade-ui-slint/tests/software_render_parity.rs`), inspeção visual dos quadros gerados, revisão independente somente leitura contra o Checklist 8.3, `sh scripts/verify.sh` e `cargo deny` nos quatro alvos homologados. [Evidências](VERIFICACAO.md#ui-01--fundação-visual-tokensslint-temas-shell-e-aboutslint).
- Reversão — retirar a branch/PR (removendo `crates/grade-ui-slint` e as exceções do Slint em `deny.toml`), sem alterar `grade-core`, persistência ou contrato IPC.

## UI-02 — Editor e Diagnóstico, `GStatusIsland` completa e Modo Simulação

- Tipo — funcionalidade (interface desktop Slint). Prioridade — marco 1 (2.º cartão da fila oficial de UI).
- Estado — Em revisão local na branch `feat/ui-02-editor-diagnostico` sobre `main` (`c68c15d`). Aguardando ensaio visual interativo (GPU e software), revisão humana do diff, commit, PR e CI remota em Ubuntu 24.04 e Windows 2022.
- Vínculos — `PLG-01`, `PLG-04`, `LOT-04`, `D07`, [Especificação de Interface, UX e Design System (Slint) §§2.3, 3.2, 6.3, 7 e 8](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt), [Manifesto](../especificacoes/MANIFESTO.md) (Emenda 1.1 e deliberação 20/12/2026) e [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md).
- Escopo — tela *Editor e Diagnóstico* (`ui/views/editor_view.slint`) com seletor na ordem oficial (`1. TraceDraw → 2. CorelDRAW → 3. Adobe Illustrator`), estados explícitos de sessão (`Desconectado`, `Conectando`, `Conectado`, `Simulado`, `Incompatível`, `Indisponível` e `Queda de sessão` `PLG-04`), versões/contrato (`0.3.0-phase3`), matriz dinâmica virtualizada de capacidades (`[CONFIRMADA]`, `[NÃO VERIFICADA]`, `[INDISPONÍVEL]`), logs `stderr` sanitizados em streaming e recuperação de queda (`Reconectar e reconciliar`); porta hexagonal `editor_port.rs` (`IpcTraceDrawPort` via `grade-connector-ipc` sem vincular crates do TraceDraw) e coordenador off-UI-thread `editor_vm.rs` com encerramento cooperativo; faixa exclusiva violeta `SimulationBanner` no topo de Conferência e Produção (mudando a ação para *Iniciar simulação* e nunca reportando capacidades confirmadas em simulação); `GStatusIsland` completa com popovers clicáveis e acessíveis para Editor, Recursos e Licença; e correção da captura incremental de `stderr` com drenagem contínua acima de 64 KiB e sanitizador streaming idempotente no `grade-connector-ipc`.
- Fora do escopo — projetos/persistência (`UI-03`), catálogo (`UI-04`), importação/lista (`UI-05`/`UI-06`), medidas (`UI-07`), peças/conferência/produção reais (`UI-08`–`UI-13`), telemetria de pressão RAM/CPU na ilha (`UI-14`), licenciamento (`UI-15`), conectores reais para CorelDRAW/Illustrator e alterações no contrato IPC `0.3.0-phase3` (`D07`).
- Verificação — testes automatizados headless e IPC real (`crates/grade-ui-slint/tests/ui_02_editor.rs`), regressões de sanitização/streaming em `crates/grade-connector-ipc/tests/contract_and_security.rs`, paridade de pixels no renderizador por software (`crates/grade-ui-slint/tests/software_render_parity.rs`), ensaio real contra o executável `grade-connector-tracedraw`, inspeção visual dos 5 quadros PNG `1280×720`, revisão independente somente leitura contra o Checklist 8.3, `sh scripts/verify.sh` (offline/locked) e `cargo deny` nos quatro alvos homologados. [Evidências](VERIFICACAO.md#ui-02--editor-e-diagnóstico-gstatusisland-completa-e-modo-simulação).
- Reversão — retirar a branch/PR, mantendo `grade-core`, persistência, `deny.toml` e contrato IPC `0.3.0-phase3` inalterados.

## Fila oficial ordenada da interface Slint (`UI-01` a `UI-16`)

Deliberada em 20/12/2026 conforme [Especificação de Interface Slint §8.1](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt), executada **um cartão por vez** e harmonizada com Emendas 1.1–1.5 (TraceDraw como 1.º editor, `CAT-08` dispensado e `D01` já integrada em `grade-store`):

| Cartão | Marco | Fatia vertical | Estado |
|---|---|---|---|
| `UI-01` | Marco 0 | `tokens.slint`, temas (Sistema/Claro/Escuro), `MotionProfile`, `GButton`, `GDrawer`, Shell Global e `AboutSlint` | Concluído ([PR #31](https://github.com/leowonidascdr/grade/pull/31)) |
| `UI-02` | Marco 1 | Tela *Editor e Diagnóstico* (TraceDraw prioritário), `GStatusIsland` completa e faixa violeta de Modo Simulação | Em revisão local |
| `UI-03` | Marco 2 | Tela *Projetos* + Diálogo *Novo Projeto* (`PRJ-01–03`, `U01`) ligada ao `WorkspaceStore` | Backlog |
| `UI-04` | Marco 2 | `GTreeSearchSelect` + Tela *Catálogo Hierárquico* (`CAT-01–07`, `U02–04`; sem `CAT-08`) | Backlog |
| `UI-05` | Marco 2 | Assistente de Importação CSV/XLSX em 2 passos sobre amostra ao vivo (`IMP-01–03`, `U07`, `G`) | Backlog |
| `UI-06` | Marco 2 | Etapa 1 *Demanda*: lista virtualizada por vestimenta, lote `LIS-02`, variações `LIS-04` e drawer `TAM-04` | Backlog |
| `UI-07` | Marco 2 | Tela *Tamanhos, Grupos e Medidas* (`TAM-01–03`, `MED-01–03`, `U06`) | Backlog |
| `UI-08` | Marco 3 | Etapa 2 *Peças e Regras*: seletor Vestimenta → Peça, `GEO-01` progressivo, *Moldes prontos* e *Vínculos* (`MOD-02–04`) | Backlog |
| `UI-09` | Marco 3 | Painel *Retângulo de impressão*, Cobertura/Sangria (`COB-01–04`) e modo global/individual | Backlog |
| `UI-10` | Marco 3 | Canvas calibrado de *Áreas Inteligentes*, âncoras, encaixe (`ARE-01–04`) e classificação/texto (`ELE-01–04`) | Backlog |
| `UI-11` | Marco 3 | Etapa 3 *Conferência*: *Prévia*, *Pré-voo* clicável, invalidação (`VAL-03`) e gate `VAL-04` | Backlog |
| `UI-12` | Marco 4 | Etapa 4 *Produção*: *Perfil de Saída* (`SAI-01`), fila virtualizada (`LOT-01`), perfis de lote e execução | Backlog |
| `UI-13` | Marco 4 | *Pausa segura*, *Cancelamento confirmado*, *Reconciliação pós-queda*, reprocessamento seletivo e histórico (`REC-01–04`) | Backlog |
| `UI-14` | Marco 4 | Telemetria de *Pressão de Recursos* na `GStatusIsland` acoplada ao `MotionProfile` | Backlog |
| `UI-15` | Marco 5 | Tela *Preferências* completa, `GCommandPalette` (`Ctrl+K`) e fluxos de *Licenciamento Online/Offline/Emergencial* | Backlog |
| `UI-16` | Expansão | Graduação construtiva avançada (`GEO-03`/`B`), biblioteca versionada completa (`MOD-01`) e equivalência com CorelDRAW/Illustrator (`L`) | Backlog |

## Marcos seguintes

As prioridades refletem a ordem dos marcos. As ADRs específicas futuras serão abertas quando houver decisão correspondente.

| ID e tipo | Vínculos e dependências | Escopo e limite |
|---|---|---|
| ENG-003 — funcionalidade, marco 2 | PRJ/CAT/LIS/IMP/TAM/MED, U01–U07 e G, D01/D06 para os recortes dependentes. | Domínio, dados, catálogo, lista, medidas e importação em fatias. Integração gráfica fora do marco. |
| ENG-004 — funcionalidade, marco 3 | GEO/COB/ARE/ELE/VAL, A, C–F, H, M–O, decisões pertinentes D02–D05, editor homologável. | Moldes prontos, referências, zonas, personalização, prévia e pré-voo. Graduação avançada fica em expansão. |
| ENG-005 — funcionalidade, marco 4 | SAI/LOT/REC, I–K, D08/D09 e contrato de saída. | Fila, lotes, falhas, checkpoint e recuperação. Publicação fica fora do marco. |
| ENG-006 — segurança e distribuição, marco 5 | Registro tecnológico §§2–3 e 8–11, cadeia de licenciamento, plataformas e versões homologáveis. | Homologar autorização, assinatura, instaladores, atualização e desempenho. Expansão de editores fica fora do marco. |

| ID | Aceite proposto, caso negativo e teste | Risco e reversão |
|---|---|---|
| ENG-003 | Dadas fixtures sintéticas, quando editar ou importar, conferir os estados e contagens de U01–U07 e G. Cancelamento preserva o estado anterior e ambiguidades exigem revisão. Cobrir domínio e persistência. | Risco de perda na migração. Verificar backup e restauração antes de adotar formato. |
| ENG-004 | Dado projeto sintético e editor disponível, quando conferir composição, comparar peça, posição, medidas e campos com o esperado. Vínculo inválido ou capacidade ausente impede a operação dependente. | Risco de efeito incorreto. Usar cópias e impedir produção quando não houver validação. |
| ENG-005 | Dadas saídas provisórias e confirmadas, quando houver queda ou falha, reconciliar antes de repetir qualquer exportação. Exercitar I–K com falhas controladas. | Risco de perda ou duplicação. Preservar mestre, checkpoints, dados e arquivos confirmados na recuperação. |
| ENG-006 | Dado instalador e autorização verificáveis, quando instalar e operar em ambiente representativo, validar os gates do candidato. Testar autorização inválida, revogação, recuperação, atualização interrompida e assinatura inválida. | Risco de autorizar indevidamente ou danificar projetos. Suspender liberação e comprovar estratégia de restauração ou rollback. |

Preserve e teste a autorização desde o primeiro caso protegido no núcleo e conector. Operações protegidas devem falhar sem autorização válida. Elementos futuros como B/D04, L e demais expansões dependem de validação e priorização D10.
