# Evidências de verificação

## ENG-004 — Revisão da ADR-0002 com investigação técnica do TraceDraw

Sessão de 11 de dezembro de 2026 na branch `docs/eng-004-adr-0002-rust`, base `c9fe964`, em Linux x86_64 com `rustc 1.100.1`, `cargo 1.100.1` e `cargo-deny 0.19.0`. A proposta inicial da ADR-0002 (`docs/eng-004-tracedraw`, commit `f85fa31`) foi rejeitada pelo responsável após investigação técnica externa. Pela Deliberação Oficial de 11 de dezembro de 2026, a [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md) foi aceita para desenvolvimento experimental e homologação, os documentos textuais vigentes foram alinhados para a revisão `1.1` ([MANIFESTO.md](../especificacoes/MANIFESTO.md), preservando os originais `.odt` 1.0 em `docs/referencias/`) e a auditoria técnica da Fase 0 foi executada em diretório scratch isolado, sem modificar `Cargo.toml` nem `deny.toml` do workspace. [Cartão](BACKLOG.md#eng-004--desenho-da-integração-de-produção-com-tracedraw).

| Etapa | Verificação e resultado |
|---|---|
| Inspeção dos artefatos externos | Leitura integral de `Investigacao_AR_TraceDraw_Grade.md` e extração/leitura em scratch dos 28 arquivos de `Grade_TraceDraw_Provas_Reproduziveis.zip` (`REPRODUZIR.md`, `verify.py`, `offline_exec.py`, `rust-core`, `rust-core60`, `rust-io`, `Cargo.lock` e logs `offline59.log`, `offline60.log`, `rust-core*.log`, `rust-io*.log`). **Escopo da evidência:** esses ensaios originais foram executados externamente em Debian 13.7 x86_64 com Rust `1.97.0` sobre TraceDraw `v0.59.0` (`04f1652`) e `v0.60.0` (`03e60a9`) com `seccomp` bloqueando sockets. |
| Alinhamento documental (rev. 1.1) | Atualização coerente de `Grade_Especificacao_Funcional.txt` (`PLG-01`, `D10`), `decisoes_tecnologicas_e_licenciamento.txt` (`§§1, 3.1, 3.3, 4, 10.4, 12`), `Grade_Diretrizes_Engenharia_de_Software.txt` (`§§7, 9.2, 11, 13`), `MANIFESTO.md`, `ADR-0002`, `docs/adr/README.md`, `BACKLOG.md` e `ESTADO.md`. Originais `.odt` 1.0 em `docs/referencias/` preservados sem alteração. `D01–D10` preservadas abertas. 104 links locais e âncoras validados sem erro. |
| Fase 0 — Compilação em Rust `1.100.1` (`v0.60.0`) | Projeto isolado em scratch (`resolver = "3"`, `rust-toolchain.toml = "1.100.1"`) ligado a `tracedraw-core`, `tracedraw-io`, `tracedraw-cdr`, `tracedraw-render` e `tracedraw-text` da tag oficial `v0.60.0` (`03e60a940df1db0c940774d67c9dc8d1ef0cb3ef`). `cargo run --locked` compilou os 175 pacotes externos e retornou 0 (`PASS Rust 1.100.1 + TraceDraw v0.60.0: shapes=2 px=454x303 cdr_findings=0 skipped=0 cdr_shapes=2`). Com pinagem Git oficial (`rev = "03e60a94..."`), `cargo clippy --all-targets --locked -- -D warnings` retornou 0 sem avisos oriundos dos crates TraceDraw (os 2 avisos de `Atomic::fetch_update` em `render`/`text` ficam sob `--cap-lints=allow` de dependência externa). |
| Fase 0 — Auditoria `cargo-deny` (4 alvos oficiais) | `cargo deny check licenses advisories` nos 4 alvos (`x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `x86_64-apple-darwin`, `aarch64-apple-darwin`) contra cópia do `deny.toml` do Grade identificou: **zero vulnerabilidades CVE/unsound/yanked**; **2 advisories `unmaintained`** — `RUSTSEC-2026-0192` (`ttf-parser 0.25.1`: 192 refs diretas em `text`/`io`/`cdr` + `rustybuzz`) e `RUSTSEC-2026-0206` (`rustybuzz 0.20.1`: 38 refs diretas em `text`); **zero copyleft obrigatório**; e **apenas 2 licenças permissivas fora da lista atual (5 crates de 175)** — `Zlib` (`slotmap 1.1.1`, `zlib-rs 0.6.9`) e `Unicode-3.0` (`unicode-ident 1.0.27`, `unicode-normalization 0.1.26`, `unicode-properties 0.1.5`). Verificado que `tracedraw` `main` (`1dedf2bb4251cf1fd1a60e56a03a9253b49246f8`) ainda usa `ttf-parser 0.25` e `rustybuzz 0.20`, tornando a substituição local incompatível com a diretriz de não divergir da engine oficial. |
| Fase 0 — Pinagem Git e `[bans]`/`[sources]` | Com `git = "https://github.com/tracedraw/tracedraw.git", rev = "03e60a940df1db0c940774d67c9dc8d1ef0cb3ef"`, `[sources] allow-git = ["https://github.com/tracedraw/tracedraw.git"]` (mantendo `unknown-git = "deny"`) passou `sources ok`. Os crates internos do TraceDraw usam `tracedraw-*.workspace = true` (path sem string de versão), o que exige `[bans] allow-wildcard-paths = true` (mantendo `wildcards = "deny"` para todas as dependências externas), resultando em `bans ok, sources ok`. |
| Fase 0 — Inventário de ativos embutidos | Auditoria de `include_bytes!`, `include_str!`, arquivos não-`.rs` e `ATTRIBUTION.md` nos 6 crates compilados (`core`, `io`, `cdr`, `cdr-format`, `render`, `text`): **0 fontes tipográficas** e **0 perfis ICC de terceiros** em código de produção (todas as fontes e `devanagari-corpus.pdf` existem somente em `testdata/`/`#[cfg(test)]` e não entram nos binários compilados); `tracedraw-io` usa `image-webp 0.2.5` (Rust puro, sem `libwebp-sys`); único ativo incluído em produção é `crates/cdr/src/document_styles.json` (clean-room, `MIT OR Apache-2.0`). |
| Evidências anteriores preservadas | A revalidação da ENG-002 e a sonda de reabertura `.tdraw`/reutilização de IDs entre SVGs homônimos da sessão de 9 de dezembro de 2026 permanecem registradas no histórico local da proposta rejeitada (`docs/eng-004-tracedraw`, commit `f85fa31`). |
| Gates do workspace Grade | `sh scripts/verify.sh` em Linux x86_64 retornou 0 sobre o workspace atual (`grade-core`). Formatação, `cargo check`, `cargo clippy -D warnings`, os 15 testes de `grade-core` (7 `catalog_search`, 5 `project_selection`, 3 `quantity`) e `cargo deny check` (`advisories ok, bans ok, licenses ok, sources ok`) passaram, preservando os dois avisos `license-not-encountered` para `BSD-2-Clause` e `BSD-3-Clause`. |
| Pendências para iniciar a Fase 1 | Aprovação individual do responsável para alterar `deny.toml` com: (1) exceções nominais/inclusão de `Zlib` (`slotmap 1.1.1`, `zlib-rs 0.6.9`) e `Unicode-3.0` (`unicode-ident 1.0.27`, `unicode-normalization 0.1.26`, `unicode-properties 0.1.5`); (2) exceção específica, temporária e experimental para `RUSTSEC-2026-0192` (`ttf-parser 0.25.1`) e `RUSTSEC-2026-0206` (`rustybuzz 0.20.1`); (3) `allow-git = ["https://github.com/tracedraw/tracedraw.git"]` e `allow-wildcard-paths = true`. Após essa aprovação, iniciar a Fase 1 (spike de leitura) e seguir para as Fases 2–5, SBOM e revisão jurídica antes de produção. |

## ENG-003 — Consulta de catálogo em U02

Sessão de 9 de dezembro de 2026 na branch `feat/eng-003-u02-busca`, base `43da505`, em Linux x86_64 com Rust 1.100.1 e cargo-deny 0.19.0. O recorte cobre as regras de consulta de CAT-02 e CAT-03 no núcleo. Os dados de teste incluem uma subseção em um nível mais profundo. [Cartão](BACKLOG.md#eng-003--consulta-de-catálogo-em-u02) · [Testes](../../crates/grade-core/tests/catalog_search.rs).

| Etapa | Verificação e resultado |
|---|---|
| Base | `43da505` passou nos cinco gates locais, com oito testes aprovados, e na CI pós-merge em Linux, Windows e macOS Intel. [CI da base](https://github.com/leowonidascdr/grade/actions/runs/48289310114). |
| Red inicial | `cargo test --workspace --locked --test catalog_search` retornou 101 com E0432 e E0599 pela ausência da API de busca. |
| Red de normalização | Com a busca limitada à conversão de caixa, o mesmo comando retornou 101. `CALCAO INFER SPORT` não encontrou Calção e `top tecnico` não encontrou Top de treino sob Treino técnico. |
| Green | `cargo test --workspace --locked --test catalog_search` retornou 0 com sete testes aprovados. A consulta vazia ou pelo ancestral manteve as vestimentas na ordem do catálogo. A consulta `top` preservou seus ancestrais uma vez cada. Foram exercitados termos parciais em ordem diferente, acentos compostos e decompostos, nível mais profundo, seções homônimas em ramos distintos, seção vazia na navegação e consulta sem resultado. |
| Dependências | `cargo generate-lockfile --offline` resolveu `unicode-normalization` 0.1.25, `tinyvec` 1.10.0 e `tinyvec_macros` 0.1.1. A decomposição canônica com `nfd` e `is_combining_mark` permite ignorar acentos na busca. As três dependências de crates.io oferecem licenças MIT ou Apache-2.0, aceitas pela política do workspace. [API verificada](https://docs.rs/unicode-normalization/0.1.25/unicode_normalization/). |
| Gates do recorte | `sh scripts/verify.sh` retornou 0 com 15 testes aprovados. O cargo-deny reportou `advisories ok, bans ok, licenses ok, sources ok` e preservou os avisos `license-not-encountered` para BSD-2-Clause e BSD-3-Clause. |
| Revisão e integração | Revisão humana e CI do PR pendentes. O cenário de criação efetiva de subseções de CAT-04 e a interação no seletor serão verificados nos recortes correspondentes. |

## ENG-003 — Primeiro recorte de domínio de U01

Sessão de 9 de dezembro de 2026 na branch `feat/eng-003-u01`, base `adccc21`, em Linux x86_64 com Rust 1.100.1 e cargo-deny 0.19.0. O recorte cobre PRJ-02, CAT-01 e LIS-03 no núcleo, com catálogo sintético em memória. [Cartão](BACKLOG.md#eng-003--primeiro-recorte-de-domínio-de-u01) · [Testes](../../crates/grade-core/tests/project_selection.rs).

| Etapa | Verificação e resultado |
|---|---|
| Base | `adccc21` teve os cinco gates locais e a CI aprovados na retomada da fundação. [CI da base](https://github.com/leowonidascdr/grade/actions/runs/48130652732). |
| Red inicial | `cargo test --workspace --locked --test project_selection` retornou 101 com E0432 porque os módulos `catalog` e `project` ainda não existiam. |
| Red de U01 | `cargo test --workspace --locked --test project_selection u01_confirms_the_remaining_selection_and_rejects_duplicate_additions` retornou 101. A segunda inclusão da Camisa esportiva devolveu `Ok(())` no lugar de `Err(AlreadyIncluded)`. |
| Green | `cargo test --workspace --locked --test project_selection` retornou 0 com cinco testes aprovados. O cenário U01 confirmou só Calção, manteve Esportiva acessível e aceitou uma única inclusão da Camisa. Os outros testes cobriram alternância de seleção, nome vazio com correção, seleção vazia e recusa de vestimenta desconhecida sem mutação. |
| Gates do recorte | `sh scripts/verify.sh` retornou 0 no diff de implementação, com oito testes aprovados no workspace. O cargo-deny reportou `advisories ok, bans ok, licenses ok, sources ok` e preservou os quatro avisos `license-not-encountered`. |
| CI e integração | Em 9 de dezembro de 2026, `gh pr view 5` confirmou o merge de `0427f12` em `4d04a7d` e os três checks `Verify` aprovados no PR. `gh run view 48279886258` confirmou os três jobs e a etapa `Verify workspace` de cada runner no SHA integrado em `main`. [PR #5](https://github.com/leowonidascdr/grade/pull/5) · [CI do PR](https://github.com/leowonidascdr/grade/actions/runs/48276176572) · [CI em `main`](https://github.com/leowonidascdr/grade/actions/runs/48279886258). |
| Pós-merge local | `git fetch origin main` e `git merge --ff-only origin/main` sincronizaram a `main` local com `4d04a7d`. `git diff --exit-code 0427f12 4d04a7d -- crates/grade-core .github/workflows/ci.yml scripts/verify.sh Cargo.lock` retornou 0. `sh scripts/verify.sh` retornou 0 em `4d04a7d` no Linux x86_64, com oito testes aprovados e os quatro avisos `license-not-encountered` já registrados. |
| Revisão humana | O responsável confirmou nesta sessão, após o merge, que revisou o diff final `0427f12` do PR #5. A confirmação fica registrada aqui. O aceite de interface e o comportamento salvo de U01 serão verificados nos recortes correspondentes. |

## ENG-002 — Prova de integração com TraceDraw

Sessão de 8 de dezembro de 2026. Base `bdaf79407514d2bee277658167426562ee0e6760`, branch `spike/eng-002-tracedraw`. Ensaios no diff local do [cartão ENG-002](BACKLOG.md#eng-002--prova-de-integração-com-tracedraw), com Linux Mint 22.3 x86_64, TraceDraw 0.59.0, plugin `0.1.0`, MCP `2024-11-05`, Python 3.12.3, Rust/Cargo 1.100.1 e cargo-deny 0.19.0. O AppImage instalado foi extraído em pasta temporária devido à indisponibilidade de FUSE. O binário e a resposta MCP identificaram a versão 0.59.0. O atalho local ainda indicava 0.58.0.

| Verificação | Comando e resultado |
|---|---|
| Base ENG-001 | `gh pr view 1` retornou o PR integrado com os três jobs aprovados. `gh run list --branch main` reportou CI aprovada no commit de merge `bdaf794`. `gh repo view` confirmou repositório privado. A API de branches reportou `protected: false` e a lista de revisões do PR veio vazia. |
| Red inicial | `python3 connectors/tracedraw/eng-002/verify.py <tracedraw>` com o comando vazio retornou 1. O desenho ainda tinha uma curva no ponto em que se esperavam duas. |
| Red do documento homônimo | O mesmo comando, com SVG homônimo e amostra de largura diferente, retornou 1 antes da validação de geometria. O plugin aceitava a amostra de 25 mm com o mesmo identificador. |
| Green no motor real, PLG-01/02 e MOD-03 | `python3 connectors/tracedraw/eng-002/verify.py <tracedraw>` retornou 0 usando uma instância com `--mcp`. A sessão conferiu `initialize`, enviou `notifications/initialized`, listou capacidades e executou as operações necessárias. Identificou página 1, camada 2, objeto 3 e duplicata 4. A curva original manteve X 20–50 mm e Y 45–60 mm. A duplicata ocupou X 65–95 mm e Y 45–60 mm. Uma chamada de desfazer restaurou o conteúdo da página. |
| Aceites negativos | O mesmo ensaio observou cinco recusas sem mudança nos dados de `document_info`. Foram exercitados falta de seleção, título diferente, dimensão diferente em documento homônimo, repetição e `Duplicate` indisponível. Somente a indisponibilidade de `Duplicate` usou uma seleção substituta, restrita ao teste. `python3 -O connectors/tracedraw/eng-002/verify.py <tracedraw>` retornou 1 com instrução explícita para rodar com asserts ativos. |
| Falha de comunicação | Com um substituto temporário que executa `sleep 21` no lugar do editor, o verificador retornou 1. Preservou o diagnóstico do prazo de 10 s para `initialize` e registrou o PID que ainda não havia saído após o fechamento de stdin. O processo substituto se encerrou sozinho. |
| Editor com janela | TraceDraw 0.59.0 com perfil temporário, Xvfb e OpenGL/llvmpipe. Foi usado **New Plugin → Install as Plugin** e o comando apareceu em **Tools → Plugins**. Sem seleção apareceu a mensagem de recusa e ficou uma forma. Com seleção, surgiram dois retângulos de 30 × 15 mm. **Ctrl+Z** voltou a uma forma. O seletor nativo de arquivo não abriu no display isolado, por isso o ensaio usou o painel Scripts. |
| Ensaio manual do responsável | Passou nos passos visuais do roteiro apresentado para `1ea2a62`. O responsável relatou que instalou o plugin e acionou o comando pelo menu. Sem seleção, o editor pediu que selecionasse um elemento. Ao selecionar o retângulo azul, a cópia apareceu à direita. **Ctrl+Z** reverteu a ação e o editor foi fechado sem salvar. O relato cobre o ensaio no editor. |
| Integridade | `sha256sum` confirmou mestre e SVG de trabalho iguais antes e depois do ensaio no editor, com SHA-256 `7bb790ff58cc04bf6862c6373b0778074c45b19e2b9195bf936f54001d01fc5a`. O plugin observado na janela tem SHA-256 `5922ed0f680a1ca1f777f9b45994eb9b360d639b35192dec7644570f18d137c7`. O desenho foi alterado apenas em memória. |
| Gates do Grade | `RUSTUP_TOOLCHAIN=stable sh scripts/verify.sh` passou com Rust 1.100.1, inclusive os três testes LIS-01 e `advisories ok, bans ok, licenses ok, sources ok`. Permaneceram quatro avisos `license-not-encountered`. O sandbox comum bloqueou a escrita no cache RustSec, e a execução com acesso autorizado ao cache passou. |
| Revisão | Uma segunda leitura reproduziu a colisão de nome, identificou a fragilidade com Python otimizado e encontrou a descoberta MCP em outra conexão. O diff de entrega inclui o teste e a validação de geometria, a recusa explícita do modo otimizado e o ensaio com uma única sessão MCP. O responsável confirmou a revisão local do diff apresentado para `1ea2a62`. De `1ea2a62` até o commit integrado em `main`, o diff contém apenas a atualização dos três registros de engenharia. |
| CI do PR | `gh pr view 2 --json headRefOid,statusCheckRollup` confirmou os três jobs `Verify` em `cafc3d7`, com Ubuntu 24.04, Windows 2022 e macOS 15 Intel. [Execução do PR](https://github.com/leowonidascdr/grade/actions/runs/48054083768) |
| Integração e CI em `main` | `gh pr view 2 --json state,mergeCommit,mergedAt` confirmou a integração em 8 de dezembro de 2026 no commit `85f469f32981313e45cd08b579b2ed48b63cd0be`. `gh run view 48080444868 --json headSha,headBranch,conclusion,jobs,url` confirmou os três jobs `Verify` e a etapa `Verify workspace` em cada runner. Revisão, ensaio no editor e gates pós-merge atendem à Definition of Done da prova. [Execução em main](https://github.com/leowonidascdr/grade/actions/runs/48080444868) |
| Revalidação do registro de encerramento | Sobre `85f469f`, com apenas alterações Markdown, `sh scripts/verify.sh` parou com retorno 1 ao tentar escrever em `~/.rustup/tmp` no sandbox. `RUSTUP_TOOLCHAIN=stable sh scripts/verify.sh` passou com acesso autorizado ao cache, Rust 1.100.1, cargo-deny 0.19.0 e os quatro avisos `license-not-encountered` já registrados. `python3 connectors/tracedraw/eng-002/verify.py <tracedraw>` passou novamente no Linux x86_64 com TraceDraw 0.59.0 e MCP `2024-11-05`, incluindo geometria, desfazer, cinco recusas e integridade dos SVGs. O ensaio visual usa a evidência já registrada pelo responsável. |

O [roteiro de reprodução](../../connectors/tracedraw/eng-002/README.md) fixa a amostra sintética e os comandos de verificação. O SVG importado teve `file: null` em `document_info`, portanto a checagem de geometria complementa o título e o nome da forma no ensaio. A proveniência continua assegurada pelo diretório e pela cópia isolados. Permanecem pendentes a estabilidade de identificação e a detecção de troca da origem (MOD-04/D02), a calibração geral (D03), o contrato do Grade (D07) e a homologação em outros sistemas. A árvore Rust e suas dependências não receberam alterações.

Fontes da integração. [Plugin JavaScript](https://tracedraw.github.io/tracedraw/help/en/customize/plugins.html) · [MCP do TraceDraw 0.59.0](https://raw.githubusercontent.com/tracedraw/tracedraw/v0.59.0/docs/behavior/mcp.md) · [Ciclo MCP 2024-11-05](https://modelcontextprotocol.io/specification/2024-11-05/basic/lifecycle)

## ENG-001 — Fundação

Sessão local de 7 de dezembro de 2026 em Linux Mint 22.3 x86_64. Consulte [ambiente](AMBIENTE.md), [tarefa](BACKLOG.md) e [referências vigentes](../especificacoes/MANIFESTO.md).

### Comandos e resultados

| Verificação | Evidência |
|---|---|
| Cópias e manifesto | As quatro cópias foram comparadas byte a byte com as fontes. SHA-256 calculado para cada original. Os bytes das quatro cópias no índice Git também coincidem. |
| Transcrições | Extração a partir de `content.xml`, conferida por segunda leitura do ODT com comparação do conteúdo textual em ordem e conferência de células e links. Especificação: 367 títulos/parágrafos. Decisões: 318 títulos/parágrafos, 84 linhas de tabela, 180 células, 28 links. Diretrizes: 333 títulos/parágrafos, 45 linhas de tabela, 90 células, 13 links. |
| Linker local | `cc -x c -o … -` com um `main` mínimo. Binário compilado e executado com retorno 0. |
| Configuração | TOML e YAML analisados localmente. Conferidos matriz, gatilhos, permissão de leitura, SHA do checkout, componentes da toolchain e uso do mesmo verificador na CI. O Cargo resolveu o workspace com o lockfile. A execução da CI está pendente. |
| Links locais | 58 destinos de links em Markdown resolvidos no workspace. |
| Sintaxe do verificador | `sh -n scripts/verify.sh` retornou 0. |
| Falta de ferramenta | Na primeira sessão, o verificador retornou 127 com Cargo ausente. Na retomada, retornou 101 no quinto gate por ausência do cargo-deny. Após a instalação de 0.19.0, os quatro primeiros gates voltaram a passar, e o verificador retornou 1 ao tentar buscar a base RustSec. |
| Propagação de falha | Em diretório temporário e com `PATH` isolado para a prova, um substituto de Cargo retornou 0 para `fmt` e 42 para `check`. O verificador retornou 42 e nenhum gate seguinte foi invocado. O substituto serviu exclusivamente para testar a orquestração do shell. |
| Lockfile | `cargo generate-lockfile --offline` gerou o lockfile com Cargo 1.100.1. `cargo metadata --offline --locked --format-version 1 --no-deps` e `cargo build --workspace --locked` passaram. |
| Git | A identidade Git configurada pelo responsável foi confirmada com `git var GIT_AUTHOR_IDENT` e `git var GIT_COMMITTER_IDENT`. O commit inicial em `main` é `b84b499`. `git remote -v` não apresentou entradas. `git check-ignore` confirmou exclusão de saídas, banco, credenciais e ambiente de teste, e inclusão potencial de Cargo.lock, manifesto e testes. Os 32 arquivos da fundação, incluindo o lockfile, estão no índice. `git diff --cached --check` e `git diff --exit-code` retornaram 0. |

### Rastrear e reproduzir o teste de LIS-01

Na [especificação](../especificacoes/Grade_Especificacao_Funcional.txt), busque `LIS-01   Criar e editar linhas por vestimenta`. A regra exige quantidade inteira e positiva. O [cartão ENG-001](BACKLOG.md) liga essa condição aos [testes](../../crates/grade-core/tests/quantity.rs) e à [função](../../crates/grade-core/src/lib.rs). A implementação interpreta um campo recebido como inteiro positivo representável por `NonZeroU64`. A capacidade do tipo é um limite de representação. O incremento cobre apenas essa condição e não fixa limites de negócio, normalização de planilha nem valor padrão.

| Etapa | Executado e observado |
|---|---|
| Red | Em cópia descartável com lockfile, `cargo test --workspace --test quantity --locked` retornou 101 e E0432 por `grade_core::parse_quantity` ausente. |
| Green | Após restaurar a função na mesma cópia, o mesmo comando passou com 3 testes, 0 falhas. |
| Refactor | A conversão padrão já representa a regra em uma chamada. Mantida após revisão, com teste e Clippy aprovados na árvore de entrega. |

Para reproduzir, mantenha os testes e o lockfile em uma cópia descartável do workspace. Deixe `lib.rs` apenas com `#![forbid(unsafe_code)]` e execute `cargo test --workspace --test quantity --locked`. Restaure a função e repita o teste.

### Gates executados na retomada

O verificador foi executado com Cargo/Rust 1.100.1, selecionado pelo pin do projeto em um diretório temporário de rustup que aponta para a instalação estável existente.

| Gate | Resultado |
|---|---|
| `cargo fmt --all -- --check` | Passou. |
| `cargo check --workspace --all-targets --locked` | Passou. |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passou com warnings tratados como erros. |
| `cargo test --workspace --locked` | Passou. 3 testes de comportamento, 0 falhas. |
| `cargo deny check` | Bloqueado na busca da base RustSec. Com cargo-deny 0.19.0, o verificador retornou 1 ao tentar acessar `https://github.com/RustSec/advisory-db`. O diagnóstico com curl confirmou falha de resolução de `github.com`. |
| `cargo deny check bans licenses sources` | Passou isoladamente, com quatro avisos de licenças permitidas ainda não usadas. O workspace mínimo só contém o crate privado e não depende de crates externos. |
| CI para PR e main | A captura enviada pelo responsável mostra o workflow de push com Ubuntu, Windows e macOS Intel aprovados. O macOS ARM ficou sem runner hospedado após várias tentativas. O workflow também registrou erro interno do GitHub e aviso de capacidade desse runner. No PR, Ubuntu, Windows e macOS Intel voltaram a passar. O macOS 15 ARM novamente ficou sem runner hospedado. O responsável relatou o mesmo problema na tentativa com macOS 26 ARM. Após reiteradas tentativas, o responsável autorizou seguir com a matriz de três runners. O verificador comum continua obrigatório nos três. |
| Homologação de editor, SO e desempenho | Pendente dos incrementos correspondentes e dos ambientes reais. Consulte a matriz e roteiro manual em [AMBIENTE.md](AMBIENTE.md). |

### Verificação no terminal do responsável

O responsável relatou a saída de `RUSTUP_TOOLCHAIN=stable sh scripts/verify.sh` após `805958e`. Formatação, compilação, Clippy e os três testes passaram. O cargo-deny retornou `advisories ok, bans ok, licenses ok, sources ok`. Os quatro avisos `license-not-encountered` indicam licenças permitidas ainda não usadas pelo workspace sem dependências externas.

O checkout foi atualizado para v6.0.2, fixado pelo SHA oficial e com suporte nativo a Node 24. Os três jobs que receberam runners no PR passaram com o checkout atualizado.

### Checklist do roteiro, seção 10

| Item | Estado e evidência |
|---|---|
| Diretório correto e preservação do material existente | OK. Projeto novo em `autodraw/Grade`. Cópias conferidas contra originais. |
| Originais, transcrições e manifesto | OK. Conferência de conteúdo e hashes registrada acima. |
| AGENTS.md com referências e instruções | OK. Links para documentos, ADRs, backlog e comando de verificação. |
| README e registros para retomada | OK. Fluxo, ambiente, estado e verificações documentados. |
| Backlog único com fundação, DoR, DoD e marcos | OK. Backlog local e fluxo versionáveis. |
| Workspace compilado, toolchain fixa e lockfile real | OK. Rust 1.100.1, build aprovada e lockfile gerado pelo Cargo. |
| Teste significativo e Red/Green demonstrados | OK. E0432 no Red e três testes passando no Green. |
| Verificador único falha em situação inválida | OK. Retornos 127 e 42 demonstrados localmente. |
| Gates locais aprovados | OK. Os cinco gates passaram, conforme a saída enviada pelo responsável. |
| Git, arquivos relevantes, ignore, histórico e conferência de dados | OK para o escopo local. Main local criada, ignore exercitado, árvore revisada e commit inicial registrado. |
| Modelos de tarefa, defeito, PR e ADR | OK. Modelos em `.github` e `docs/adr`. |
| CI versionada e coerente com verificação local | OK na árvore local. O workflow versionado usa o verificador comum. Execução remota parcial no primeiro push. |
| Privacidade do remoto, CI executada e proteção de main | Parcial. Repositório privado confirmado e três jobs aprovados no PR e em `main`. Proteção indisponível no plano atual. Consulte a retomada abaixo. |
| Ambientes, plataformas e verificações não cobertos identificados | OK. [AMBIENTE.md](AMBIENTE.md) e tabela de gates. |
| Nenhuma D01–D10 fechada | OK. Pendências preservadas e referenciadas em [ESTADO.md](ESTADO.md). |
| Nenhuma funcionalidade demonstrativa declarada real | OK. Entrega restrita à fundação e à regra inicial. |
| Relatório recebido e aprovação humana | Aceite registrado pelo responsável em 9 de dezembro de 2026. Consulte a retomada abaixo. |

### Retomada do aceite da fundação

Em 9 de dezembro de 2026, na branch `docs/eng-001-aceite` a partir de `adccc21`, a retomada foi limitada aos registros de engenharia e à coleta de evidências do ENG-001.

| Verificação | Evidência |
|---|---|
| Gates locais | `sh scripts/verify.sh` parou com retorno 1 no sandbox ao tentar escrever em `~/.rustup/tmp`. Com acesso autorizado ao cache, o mesmo comando instalou a toolchain fixada e retornou 0 no Linux x86_64, com Rust 1.100.1, cargo-deny 0.19.0 e três testes LIS-01 aprovados. O cargo-deny manteve os quatro avisos `license-not-encountered` e reportou `advisories ok, bans ok, licenses ok, sources ok`. Os arquivos usados pelos gates são os de `adccc21`. |
| CI da base | `gh run list --branch main` confirmou CI aprovada em `adccc21` e no merge da fundação `bdaf794`. [CI de `adccc21`](https://github.com/leowonidascdr/grade/actions/runs/48130652732) · [CI de `bdaf794`](https://github.com/leowonidascdr/grade/actions/runs/48029703195). |
| Proteção de `main` | `gh api repos/leowonidascdr/grade/branches/main` retornou `protected: false` em `adccc21`. A consulta ao endpoint `/branches/main/protection` retornou HTTP 403 indicando que o recurso exige plano compatível para este repositório privado. [Disponibilidade da proteção](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches). |
| Aceite humano | O responsável aceitou a fundação nesta sessão, após receber o relatório e o PR de referência, com a resposta “Sim, somente com revisão humana e CI verde. Siga.” A consulta ao PR #1 retornou listas vazias de revisões e comentários. [PR #1](https://github.com/leowonidascdr/grade/pull/1) · [Checklist humano, roteiro §15](../referencias/Grade_Roteiro_de_Inicializacao_e_Operacao.txt). |
| Integração do registro de aceite | Em 9 de dezembro de 2026, `gh pr view 4` confirmou o merge de `8f84a1b` em `3768725` e os três checks `Verify` aprovados no PR. `git diff --exit-code 8f84a1b 3768725` retornou 0. `gh run view 48279743035` confirmou os três jobs e a etapa `Verify workspace` de cada runner em `main`. O responsável confirmou nesta sessão, após o merge, que revisou o diff final `8f84a1b` do PR #4. [PR #4](https://github.com/leowonidascdr/grade/pull/4) · [CI do PR](https://github.com/leowonidascdr/grade/actions/runs/48276118329) · [CI em `main`](https://github.com/leowonidascdr/grade/actions/runs/48279743035). |

Enquanto o repositório privado estiver no plano atual, o procedimento aceito aplica o [fluxo vigente](FLUXO.md) por conferência do mantenedor. Integrar mudanças por PR, após registro de revisão humana e sucesso dos três jobs `Verify` no SHA do PR. Proibir push direto, force push e reescrita de `main` pelo procedimento e conferir a CI no SHA integrado. Esse controle é manual. Antes da distribuição crítica, habilitar proteção no provedor com PR obrigatório, os três checks `Verify` e bloqueio de force push, ou migrar para um remoto privado com controles equivalentes, conforme o roteiro §8.
