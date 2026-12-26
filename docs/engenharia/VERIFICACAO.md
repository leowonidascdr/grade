# Evidências de verificação

## ENG-004 — Modo Econômico, memória e retomada (Fase 4)

Em 14/12/2026, sobre `b008b49`, em Linux Mint 22.3 x86_64, Intel Core i7-7500U, 8 GB de RAM, Rust 1.100.1, TraceDraw `03e60a9`. Ensaios locais em `release`, com modelos sintéticos. Uma rodada final por cenário JPEG. As leituras de RSS ao concluir unidades são amostras e o pico do worker usa o máximo do processo registrado pelo Linux. A comparação de tempos é exploratória, sujeita à variação de I/O local.

### Conector e diagnóstico

O supervisor pode iniciar o conector por `ConnectorSession::connect_economic`. A opção de inicialização `--economic` preserva o protocolo 0.3.0 e o modo padrão. Abaixo de 15% de RAM disponível no Linux, o supervisor econômico devolve `MemoryPressure` antes de enviar plano, prévia ou exportação. O chamador deve aguardar um ponto seguro. Diagnóstico e fechamento continuam disponíveis. O worker isolado renova os caches tipográficos depois de 80 exportações bem-sucedidas, ou 40 quando a RAM disponível está em até 25%. Exportações e unidades são contagens distintas. Os limiares experimentais aguardam calibração D08.

Uma cópia temporária instrumentada de `tracedraw-text` mediu, após 320 jogadores únicos, 640 entradas de shaping (5.980.528 bytes pela estimativa interna) e 640 contornos (5.148.528 bytes nos elementos dos caminhos). O cache de layout ficou limitado a 16 entradas. Os dois números em bytes não equivalem a alocações exclusivas nem se somam diretamente ao RSS. Limpar apenas os contornos a cada 80 unidades reduziu o pico de 54,79 para 48,93 MiB. Limpar apenas o shaping resultou em 48,16 MiB. Os 320 hashes JPEG coincidiram nos três ensaios. Há retenção identificável por texto e não há evidência suficiente para descartar ou afirmar vazamento adicional.

O código integrado usa o motor original. No processo offline, sem fontes remotas oferecidas, renovar a lista vazia com `offer_families(&[])` invalida os caches em conjunto nesta revisão. Esse efeito é específico da implementação. O teste de regressão verifica expulsão do shaping e igualdade da geometria. Revalidar em toda atualização. Nunca usar esse procedimento em um editor interativo ou com catálogo remoto ativo.

Para 3.200 personalizações com PDF em staging e prévia a cada 32 unidades, com 10 repetições por modelo de teste, o conector real apresentou os resultados abaixo. O lote reutiliza o caminho de staging em cada exportação. Em todas as execuções o mestre foi preservado, o diretório temporário foi removido e o worker permaneceu o mesmo.

| Rodada | Modo | Pico do worker | Maior RSS consolidado amostrado | Tempo total | p95 por unidade |
|---|---|---:|---:|---:|---:|
| Inicial | Padrão | 193,75 MiB | 195,03 MiB | 42,04 s | 16,44 ms |
| Inicial | Econômico | 41,52 MiB | 42,97 MiB | 41,95 s | 14,16 ms |
| Final | Padrão | 195,12 MiB | 195,03 MiB | 42,90 s | 13,47 ms |
| Final | Econômico | 42,61 MiB | 43,33 MiB | 39,79 s | 13,40 ms |

A rodada final inclui a consulta de memória antes de enviar comandos com efeito. A redução no pico do worker foi 78,2%. O máximo consolidado amostrado pode ficar abaixo do pico do worker entre amostras. Na unidade econômica mais lenta da rodada final, 403 ms foram consumidos em aplicar o plano e 507 ms na exportação, sem prévia. Esses tempos incluem IPC e I/O. Não permitem isolar a causa do pico dentro de cada chamada.

### Ensaio sequencial de JPEG e recuperação

O exemplo `economic_batch` mantém a cópia em memória com um passo de desfazer, altera nome e número, renderiza a página, converte RGBA para RGB no mesmo buffer no perfil econômico e codifica JPEG com qualidade 90. Valida decodificação, dimensões pelo arredondamento oficial e SHA-256. Registra o JPEG provisório no SQLite local antes de criar a saída sem sobrescrever arquivos. Confirma após releitura e sincronização, liberando o BLOB. A dependência de desenvolvimento `rusqlite` 0.44 com SQLite incorporado e sem cache de consultas opcional segue o registro tecnológico §6. O ensaio usa WAL e `synchronous=FULL`.

| Modelo e lote | Modo | Pico do worker | Tempo total | Limpezas / trocas |
|---|---|---:|---:|---:|
| 50 objetos, 320 × 96 DPI | Padrão | 56,91 MiB | 25,32 s | 0 / 0 |
| Mesmo lote | Econômico | 43,16 MiB | 18,85 s | 4 / 0 |
| Mesmo lote | Troca fixa a cada 80 | 39,03 MiB | 18,56 s | 0 / 3 |
| 250 objetos, 90 × 300 DPI | Padrão | 123,63 MiB | 34,82 s | 0 / 0 |
| Mesmo lote | Econômico | 98,38 MiB | 33,88 s | 2 / 0 |

Todos os JPEGs personalizados coincidiram por SHA-256 nas estratégias da mesma resolução e os mestres ficaram intactos. As rodadas incluem gravação, checkpoints e início e fim dos processos. Na rodada de 96 DPI a mediana individual foi 48,28 ms no Econômico e 46,27 ms no padrão. Os tempos totais sofreram picos de gravação. Dos 1.133 ms da unidade econômica mais lenta, 403 ms foram para o registro provisório e 689 ms para gravar e confirmar. Em 300 DPI, a mediana de conversão e codificação foi 264,50 ms contra 38,38 ms de renderização. A troca fixa obteve o menor pico em 96 DPI. O modo adaptativo preserva a sessão quando o consumo estabiliza.

O ensaio consulta a memória a cada unidade. Além da janela periódica, experimenta limpeza com crescimento de 8 MiB (4 MiB sob atenção). Recicla somente entre unidades confirmadas se houver crescimento adicional após limpeza e o crescimento acumulado atingir duas vezes a referência, ou com crescimento adicional e alerta consolidado. A primeira regra confundia alocação inicial de raster com crescimento persistente, provocando 29 trocas em 90 unidades a 300 DPI. O teste de regressão protege contra a repetição desse comportamento.

Pausa, cancelamento confirmado, queda real do worker descartável, adulteração de saída e do mestre e falha simulada de escrita foram exercitados em lotes de 20. Na retomada, o teste externo conferiu hashes e datas de modificação das unidades anteriores. O cancelamento permaneceu terminal, arquivos divergentes levaram a revisão, a queda permitiu concluir o lote sem duplicar os anteriores. Testes automatizados também cobrem `SQLITE_FULL` por limite de páginas em memória, restauração de BLOB pendente, saída já escrita sem confirmação, conflito e desaparecimento de arquivo confirmado. Saídas parciais exigem revisão. A falta de espaço física e a perda de energia não foram provocadas no computador.

### Reprodução

Executar na raiz do repositório, com pasta local exclusiva e nova para cada lote.

```bash
sh scripts/verify.sh
cargo test --locked -p grade-connector-tracedraw --examples
cargo build --locked --release -p grade-connector-tracedraw --bin grade-connector-tracedraw --example phase3_benchmark --example economic_batch --example jersey_jpeg
d=$(mktemp -d)
target/release/examples/phase3_benchmark --batch 3200 > "$d/standard.json"
target/release/examples/phase3_benchmark --batch 3200 --economic > "$d/economic.json"
for mode in standard economic rotate; do
  target/release/examples/economic_batch new "$d/$mode" 320 96 "$mode" > "$d/$mode.log"
done
for mode in standard economic; do
  target/release/examples/economic_batch new "$d/large-$mode" 90 300 "$mode" > "$d/large-$mode.log"
done
```

Para pausar o exemplo, criar `PAUSE` na pasta do lote. Para continuar, retirar esse marcador e executar `target/release/examples/economic_batch resume PASTA_DO_LOTE`. Para simular um cancelamento já confirmado pelo responsável, criar `CANCEL_CONFIRMED` na pasta do lote. Preservar a pasta inteira na recuperação. O exemplo é exclusivo para ensaios locais com dados sintéticos gerados por ele.

`sh scripts/verify.sh` aprovado com 47 testes e os quatro controles do cargo-deny, com avisos de versões duplicadas. O teste adicional de fronteiras do benchmark também passou. O fluxo completo de JPEG e SQLite está isolado no exemplo. A fila definitiva de produção, decisões D08/D09, arquivos reais, autorização comercial, homologação multiplataforma, sinais nativos de pressão fora do Linux, CI e revisão humana seguem pendentes.

## ENG-004 — Personalização direta com saída JPEG (LOT-01–03, D08)

Em 14/12/2026, no Linux Mint 22.3 com i7-7500U e 8 GB, o exemplo isolado `jersey_jpeg` usou o modelo sintético médio da Fase 3 (50 objetos, 300 × 200 mm). A cada unidade, um lote de dois comandos `SetShapeKind` substituiu o nome e o número da cópia em memória. O histórico de desfazer ficou limitado a um passo. TraceDraw renderizou a página inteira a 96 DPI. O codec JPEG da dependência de desenvolvimento `image`, já presente no lockfile via TraceDraw, codificou em RGB com qualidade 90. Não houve IPC, PDF nem gravação de cópia vetorial intermediária por jogador.

| Estratégia para 320 unidades | Pico de RSS do processo | Tempo externo |
|---|---:|---:|
| Uma cópia aberta | 54,01 MiB | 10,13 s |
| Reabrir o modelo a cada unidade no mesmo processo | 54,55 MiB | 10,51 s |
| Quatro processos sequenciais de 80 unidades | 38,58 MiB | 10,44 s |
| Controle com nome e número constantes | 33,71 MiB | 9,89 s |

Uma rodada final por cenário com o mesmo executável. O tempo externo inclui inicialização, criação do modelo sintético, escrita, releitura e saída do processo. O pico dos blocos é o maior dos quatro processos. Os 1.280 JPEGs decodificaram em 1134 × 756 pixels. As três séries personalizadas coincidiram por SHA-256 em cada posição e tiveram 320 hashes distintos por série. O controle teve um único hash. Todos os mestres ficaram intactos.

Na cópia aberta o RSS cresceu de 32,07 para 54,01 MiB. A recarga por unidade teve evolução semelhante. O controle estabilizou próximo de 33,7 MiB. Os dados são compatíveis com retenção por texto no processo, sem isolar o cache específico. Reiniciar por blocos reduziu o pico em 28,6% e acrescentou 0,31 s. Falta calibrar com modelos reais, fontes finais e resolução de produção. D08 continua aberta. O ensaio não simulou pressão crítica de RAM, estado que exige interromper novas operações até um ponto seguro.

Reprodução em Bash, com diretórios descartáveis novos

```bash
cargo build --release --locked --example jersey_jpeg
d=$(mktemp -d)
for m in reuse reload fixed; do
  target/release/examples/jersey_jpeg "$m" "$d/$m" 320 > "$d/$m.json"
done
for i in 0 80 160 240; do
  target/release/examples/jersey_jpeg reuse "$d/block$i" 80 "$i" > "$d/block$i.json"
done
```

Verificação local aprovada com `sh scripts/verify.sh` (38 testes e avisos de versões duplicadas) e `cargo test --locked --example phase3_benchmark` (um teste adicional).

## ENG-004 — Fase 4 em andamento (PLG-04, REC-02 e D08)

Em 14/12/2026, sobre a base `cc6658a`, o teste Unix `phase4_suspend_on_lost_mutation_reply_before_or_after_staging` falhou primeiro com EOF e depois com divergência de hash. Após a correção, o supervisor suspende a sessão e devolve `Indeterminate` com método e causa se perder a resposta de uma operação com efeito ou falhar ao validar seu artefato. Respostas explícitas de erro RPC continuam distintas. O teste utiliza um worker simulado e cobre queda e timeout antes e depois da gravação, JSON corrompido, truncado, quadro excessivo e hash divergente. Verifica a recusa de novo comando, a presença esperada do arquivo pendente e a preservação do mestre e de uma saída confirmada. O staging continua temporário durante a vida do workspace. Ainda falta reconciliação durável entre processos.

`sh scripts/verify.sh` passou localmente no Linux Mint 22.3 com 38 testes e os quatro controles do cargo-deny, com avisos de versões duplicadas. O teste adicional de fronteiras da reciclagem passou separadamente. Reprodução no i7-7500U com 8 GB e Rust 1.100.1

```sh
cargo test --locked -p grade-connector-tracedraw --example phase3_benchmark
cargo build --locked --release -p grade-connector-tracedraw --bin grade-connector-tracedraw --example phase3_benchmark
target/release/examples/phase3_benchmark --batch 3200
target/release/examples/phase3_benchmark --batch 3200 --recycle-every 400
target/release/examples/phase3_benchmark --batch 3200 --repeat-text
```

| Cenário | Tempo | p95 por unidade | Máximo por unidade | Maior RSS do worker amostrado | Maior RSS consolidado amostrado |
|---|---:|---:|---:|---:|---:|
| Textos únicos | 47,81 s | 21,18 ms | 1.107,61 ms | 189,21 MiB | 196,24 MiB |
| Textos únicos com 7 trocas | 42,58 s | 19,79 ms | 911,13 ms | 51,20 MiB | 57,52 MiB |
| Nome e número repetidos | 41,95 s | 18,67 ms | 383,94 ms | 30,50 MiB | 37,53 MiB |

Uma rodada sequencial por cenário, 10 repetições por tamanho de modelo e um lote por cenário. Em todos, o SHA-256 do mestre foi preservado, o diretório de sessão foi removido e nenhum alerta disparou. A duração total inclui a troca entre unidades, a latência individual exclui essa etapa. Os tempos variaram entre rodadas e não demonstram ganho de desempenho.

Com textos únicos, o RSS do worker cresceu de 26,09 a 189,21 MiB. Repetir textos estabilizou o consumo próximo de 30 MiB. A revisão `03e60a9` de TraceDraw mantém caches de contornos e layout dependentes de texto em `crates/text/src/lib.rs`. O contraste é compatível com retenção nesses caches, mas não identifica o alocador responsável nem demonstra vazamento. A reciclagem opcional reduziu em 70,7% o maior RSS consolidado amostrado. Apenas o benchmark troca o processo depois de validar a unidade e confirmar o fechamento da sessão. Calibrar D08 com arquivos reais, instrumentar alocações e separar tempos de gravação e renderização para investigar os extremos.

## ENG-004 — Fase 3 em Linux Mint com 8 GB de RAM

Em 14/12/2026, o responsável autorizou a integração do [PR #12](https://github.com/leowonidascdr/grade/pull/12) após aprovação dos três jobs do PR. A árvore de `5882c0d` é idêntica à de `cc6658a` em `main`. Nessa árvore, `sh scripts/verify.sh` passou com 37 testes, sem falhas ou testes ignorados, e os quatro controles do cargo-deny passaram com avisos de versões duplicadas.

Linux Mint 22.3 x86_64, Intel Core i7-7500U (4 processadores lógicos), Intel HD Graphics 620, 7,6 GiB de RAM visível e Rust 1.100.1. Comandos na raiz do projeto

```sh
cargo build --offline --locked --release -p grade-connector-tracedraw --bin grade-connector-tracedraw --example phase3_benchmark
target/release/examples/phase3_benchmark --reps 10 --batch 320
target/release/examples/phase3_benchmark --reps 10 --batch 3200
```

Na primeira execução, as medianas até a primeira prévia foram 129,35 ms, 133,55 ms e 188,51 ms para os modelos pequeno, médio e grande. Com a sessão aberta, as medianas a 96 DPI foram 12,46 ms, 43,20 ms e 167,90 ms. O maior pico consolidado entre os três modelos foi 137,05 MiB.

| Unidades | Tempo | Unid/s | p50 | p95 | Máximo | Maior RSS consolidado amostrado |
|---|---|---|---|---|---|---|
| 320 | 3,60 s | 89,00 | 9,90 ms | 13,11 ms | 118,00 ms | 51,64 MiB |
| 3.200 | 43,25 s | 73,99 | 9,93 ms | 13,47 ms | 867,93 ms | 194,87 MiB |

Cada lote foi executado uma vez. Ambos preservaram o SHA-256 do mestre, removeram a pasta de sessão e terminaram sem alertas de memória. No ensaio ampliado, o RSS do worker passou de 26,51 MiB para 188,00 MiB, com pico de 194,57 MiB. Investigar o crescimento da memória e as latências extremas antes de definir uma política de reciclagem do worker. O ensaio com modelos sintéticos em Linux não encerra a homologação multiplataforma.

[CI pós-merge](https://github.com/leowonidascdr/grade/actions/runs/49291615679) aprovada em Ubuntu 24.04, Windows 2022 e macOS 15 Intel.

## ENG-003 — Lista de personalizações, variações e importação (LIS-01–04 e IMP-01–03)

Sessão de 15 de dezembro de 2026 na branch `feat/eng-003-lista-importacao` (empilhada sobre `feat/eng-003-tamanhos-medidas` `dba9f8f`), em Linux x86_64 com `rustc 1.100.1`, `cargo 1.100.1` e `cargo-deny 0.19.0`. Implementação integral no domínio puro `grade-core` (`#![forbid(unsafe_code)]`), sem novas dependências externas e sem alterar `grade-connector-ipc`, `grade-connector-tracedraw`, `Cargo.lock`, `deny.toml` ou `docs/referencias/`. [Cartão](BACKLOG.md#eng-003--lista-de-personalizações-variações-e-importação-lis-0104-e-imp-0103).

| Etapa | Verificação e resultado |
|---|---|
| TDD Red → Green | Suíte [records_and_import.rs](../../crates/grade-core/tests/records_and_import.rs) (5 testes cobrindo U04, U05, U07, aceite G, LIS-01–04 e IMP-01–03) falhou no Red (`E0432`/`E0599`) antes da implementação e passou **5/5** após criar [records.rs](../../crates/grade-core/src/records.rs), [import.rs](../../crates/grade-core/src/import.rs) e atualizar [project.rs](../../crates/grade-core/src/project.rs) e [catalog.rs](../../crates/grade-core/src/catalog.rs). |
| Cobertura funcional verificada | (1) Inclusão e edição contextual de registros por vestimenta (`nome` e `número` opcionais em texto preservando `"07"`, `quantidade` inteira positiva, tamanhos restringidos pelo grupo ativo e limpeza/revisão de tamanho ao trocar grupo, exclusão confirmada; `LIS-01`, `U05`); (2) Variações isoladas por vestimenta e projeto (`Raglan` só aceita após cadastro naquela vestimenta do projeto, remoção confirmada marcando linhas afetadas para revisão; `LIS-04`, `U05`); (3) Retirada confirmada de vestimenta do projeto mantendo os registros intactos para associação em conjunto sem adivinhar destino ambíguo (`LIS-02`, `LIS-03`, `U04`); (4) Leitura de CSV (`;`, `,`, `\t`, aspas, BOM) e pastas multi-aba selecionando automaticamente a primeira aba com cabeçalho e dados, troca de aba atualizando amostra, sugestões de mapeamento (`Jogador → Nome`, `Nº → Número`, `Tam. → Tamanho`, `Qtd. → Quantidade`), exigência de coluna `Tamanho`, bloqueio de destino repetido, preservação de zeros em texto e em formatos Excel reconhecidos (`"00"`) sem inventar zeros perdidos, e decisão explícita de `Acrescentar`, `Substituir` ou `Cancelar` quando já existem registros (`IMP-01–03`, `U07`, `G`). |
| Regressão e gates oficiais | `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**54/54** testes aprovados: 32 em `grade-core`, 9 em `grade-connector-ipc` e 13 em `grade-connector-tracedraw`) e `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`). |
| Pendências | Revisão humana do diff, commit/PR com CI remota nos 3 runners, leitor físico de arquivos `.xlsx` em adaptador de E/S fora do núcleo, regras de `CAT-08`/`PRJ-01–04`/`COB-01–02`, interface e persistência (`D01`). |

## ENG-003 — Grupos, tamanhos, medidas e demanda (TAM-01–04 e MED-01–04)

Sessão de 15 de dezembro de 2026 na branch `feat/eng-003-tamanhos-medidas` (empilhada sobre `feat/eng-003-catalogo-gestao` `d18eee9`), em Linux x86_64 com `rustc 1.100.1`, `cargo 1.100.1` e `cargo-deny 0.19.0`. Implementação integral no domínio puro `grade-core` (`#![forbid(unsafe_code)]`), sem novas dependências externas e sem alterar `grade-connector-ipc`, `grade-connector-tracedraw`, `Cargo.lock`, `deny.toml` ou `docs/referencias/`. [Cartão](BACKLOG.md#eng-003--grupos-tamanhos-medidas-e-demanda-tam-0104-e-med-0104).

| Etapa | Verificação e resultado |
|---|---|
| TDD Red → Green | Suíte [sizing_and_measurements.rs](../../crates/grade-core/tests/sizing_and_measurements.rs) (5 testes cobrindo TAM-01–04, MED-01–04, U06, U07 e confirmações obsoletas) falhou no Red (`E0432`/`E0599`) antes da implementação e passou **5/5** após criar [sizing.rs](../../crates/grade-core/src/sizing.rs) e integrar em [catalog.rs](../../crates/grade-core/src/catalog.rs). |
| Cobertura funcional verificada | (1) Criação de grupos vazios ou padrão (`PP, P, M, G, GG` com `M` como referência e dimensões iniciais `Largura` e `Altura`), renomeação com unicidade na vestimenta, movimentação preservando medidas/referência e exclusão confirmada (`TAM-01`, `TAM-02`); (2) Tamanhos personalizados, renomeação com retorno do rótulo anterior, bloqueio de exclusão da referência em uso por proporções ativas e revalidação defensiva em confirmações obsoletas (`TAM-03`, `U06`); (3) Dimensões personalizadas propagadas para todos os tamanhos, armazenamento canônico em milímetros preservando comprimento ao alternar `cm`/`mm`, cálculo `referência × % ÷ 100` (`50 cm × 110% = 55 cm / 550 mm`), bloqueio de percentual na própria referência, limpeza de base levando dependentes a `"Aguardando base"` sem substituir por zero e troca de referência com revisão prévia e invalidação de dependentes (`MED-01–03`, `U06`); (4) Inferência contextual de demanda por vestimenta, grupo e tamanho somando linhas e quantidades separadamente, sinalização para revisão em rótulos/grupos ausentes ou movidos e resumo de graduação por vestimenta (`TAM-04`, `MED-04`, `U07`). |
| Regressão e gates oficiais | `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**49/49** testes aprovados: 27 em `grade-core`, 9 em `grade-connector-ipc` e 13 em `grade-connector-tracedraw`) e `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`). |
| Pendências | Revisão humana do diff, commit/PR com CI remota nos 3 runners, integração com lista/importação (`LIS-01–04`, `IMP-01–03`), interface e persistência (`D01`). |

## ENG-003 — Gestão de catálogo (CAT-04 a CAT-07)

Sessão de 15 de dezembro de 2026 na branch `feat/eng-003-catalogo-gestao`, base `main` `cc6658a`, em Linux x86_64 com `rustc 1.100.1`, `cargo 1.100.1` e `cargo-deny 0.19.0`. Implementação integral em memória no domínio puro `grade-core` (`#![forbid(unsafe_code)]`), sem novas dependências externas e sem alterar `grade-connector-ipc`, `grade-connector-tracedraw`, `Cargo.lock`, `deny.toml` ou `docs/referencias/`. [Cartão](BACKLOG.md#eng-003--gestão-de-catálogo-cat-04-a-cat-07).

| Etapa | Verificação e resultado |
|---|---|
| TDD Red → Green | Suíte [catalog_management.rs](../../crates/grade-core/tests/catalog_management.rs) (7 testes cobrindo CAT-04, CAT-05, CAT-06, CAT-07, U02, U03, U04 e casos de borda) falhou no Red (`E0432`/`E0599`) antes da implementação e passou **7/7** após atualizar [catalog.rs](../../crates/grade-core/src/catalog.rs) e [project.rs](../../crates/grade-core/src/project.rs). |
| Cobertura funcional verificada | (1) Criação de seções na raiz ou aninhadas e de vestimentas com grupo padrão `"Padrão"` (`PP, P, M, G, GG`), bloqueio de nomes vazios, pais ausentes e duplicatas do mesmo tipo no mesmo pai (ignorando caixa/acentos), preservando ramos homônimos e criação contextual no rascunho de projeto (`CAT-04`, `U02`); (2) Validação de ícones Lucide e imagens PNG/JPEG/WebP de até `400 KB`, edição e remoção de representação isoladas em rascunho reversível (`CAT-05`); (3) Movimentação de seções e vestimentas preservando identidade, descendentes e grupos de tamanho, com bloqueio de auto-ciclo, ciclo para descendente, vestimenta na raiz e colisão no destino, além de preservação da ordem quando o pai não muda (`CAT-06`, `U03`); (4) Exclusão em duas etapas com confirmação explícita e irreversível, bloqueando seção com filhos, vestimenta em uso em projeto e última vestimenta do catálogo, revalidando defensivamente na confirmação e separando a retirada do projeto (`LIS-03`, `CAT-07`, `U04`). |
| Regressão e gates oficiais | `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**44/44** testes aprovados: 22 em `grade-core`, 9 em `grade-connector-ipc` e 13 em `grade-connector-tracedraw`) e `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`). |
| Pendências | Revisão humana do diff, commit/PR com CI remota nos 3 runners, integração com interface e persistência (dependentes de `D01` e da frente de interface). |

## ENG-004 — Fase 3 (benchmarks controlados em release e telemetria separada de RAM)

Sessão de 12 de dezembro de 2026 na branch `spike/eng-004-fase3-benchmarks`, base `main` `a1ac819` (merge do [PR #11](https://github.com/leowonidascdr/grade/pull/11) da Fase 2 após aprovação 3/3 na CI [48903615960](https://github.com/leowonidascdr/grade/actions/runs/48903615960)). Ambiente de medição: Linux `7.0.0-44-generic` (Ubuntu 24.04 x86_64), `AMD Ryzen 5 3500X 6-Core Processor` (6 núcleos lógicos), `15 935 MiB` RAM (observação: acima da máquina de referência oficial de `8 GB RAM`, que segue pendente para a Fase 5), `rustc 1.100.1`, `cargo 1.100.1`, `cargo-deny 0.19.0`, binário `target/release/grade-connector-tracedraw` (`28,0 MiB`, vs `160 MB` do binário GUI/MCP oficial). Zero novas dependências externas e zero alterações em `crates/grade-core`, `Cargo.lock`, `deny.toml` ou `docs/referencias/`. [Cartão](BACKLOG.md#eng-004--desenho-da-integração-de-produção-com-tracedraw) · [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md).

| Etapa | Verificação e resultado |
|---|---|
| TDD Red → Green — telemetria e `ping` | `grade-connector-ipc` ([telemetry.rs](../../crates/grade-connector-ipc/src/telemetry.rs)): RED com E0432 → GREEN **9/9** testes em [contract_and_security.rs](../../crates/grade-connector-ipc/tests/contract_and_security.rs) validando metas `100/300 MiB`, alerta consolidado `500 MiB` mesmo com orquestrador baixo e worker alto (`20 + 490 = 510 MiB`), invariante `hard_quota_kill_forbidden == true`, leitura real `/proc/<pid>` em Linux e `LatencyStats`. No worker ([rpc.rs](../../crates/grade-connector-tracedraw/src/rpc.rs)): RED (`-32601` em `ping`) → GREEN **37/37** testes do workspace com `--locked`. |
| Transporte IPC puro (`ping`, 50 reps, `release`) | `response_frame_bytes = 95 B`; latência **p50 `0,012 ms`**, **p95 `0,014 ms`** (`min 0,011`, `max 0,018 ms`). Repouso: orquestrador `7,24 MiB`, worker `5,63 MiB`, consolidado **`12,87 MiB`** (meta repouso `< 100 MiB`). |
| Fixtures sintéticos `release` (`10` reps cold e `10` warm) | **Pequeno (`120 × 80 mm`, 7 objetos, `1 731 B`):** cold TTFP p50 `54,67 ms` / p95 `67,75 ms` (`connect 1,46 ms`, 1.º `inspect 48,87 ms` com carga `fontdb`, `preview 5,14 ms`); warm p50/p95 — `inspect 0,36/0,39 ms`, `apply_plan 3,74/3,82 ms`, `preview 96 DPI 8,02/9,67 ms`, `export PDF 2,90/3,90 ms`, `CDR v27 3,91/4,04 ms`, `SVG 2,13/2,16 ms`, `PNG 7,93/8,09 ms`; quadros `510–3 848 B`; RAM pico consolidada `43,40 MiB` (`7,40` orq. + `36,00` worker). **Médio (`300 × 200 mm`, 50 objetos, `4 359 B`):** cold TTFP p50 `60,67 ms` / p95 `67,58 ms`; warm p50/p95 — `inspect 1,06/1,16 ms`, `apply_plan 3,15/3,24 ms`, `preview 19,07/24,17 ms`, `PDF 5,65/5,73 ms`, `CDR 3,98/5,97 ms`, `SVG 4,05/4,09 ms`, `PNG 19,98/23,94 ms`; quadros `511–20 006 B`; RAM pico consolidada `58,13 MiB` (`7,46` + `50,67`). **Grande (`600 × 400 mm`, 250 objetos, `14 816 B`):** cold TTFP p50 `83,41 ms` / p95 `83,94 ms`; warm p50/p95 — `inspect 4,09/5,33 ms`, `apply_plan 7,54/10,74 ms`, `preview 79,07/101,09 ms`, `PDF 19,91/23,94 ms`, `CDR 13,98/16,25 ms`, `SVG 10,10/12,29 ms`, `PNG 71,13/94,06 ms`; quadros `511–76 640 B` (`74,8 KiB` vs teto `4 MiB`); RAM pico consolidada **`141,08 MiB`** (`7,57` + `133,51`, sem alerta `500 MiB`). |
| Lote de `320` unidades personalizadas (aceite `I`, fixture médio) | Comando `cargo run --release -p grade-connector-tracedraw --example phase3_benchmark --locked -- --reps 10 --batch 320`: **320 unidades (`apply_plan` nome acentuado + número `"001".."320"` + export PDF + prévia 96 DPI a cada 32 unidades) em `3,58 s` (`89,34 unid/s`)**. Latência por unidade: **p50 `10,05 ms`**, **p95 `12,06 ms`**, `max 57,23 ms`. CPU worker normalizada em 6 núcleos: **`9,91%`** (`2 130 ms` CPU). Pico de disco em staging: **`45,84 KiB`**, limpeza integral verificada (`session_dir_cleaned_on_drop: true`) e mestre intacto (`master_sha256_intact: true`). Curva de RSS do worker: `27,74 MiB` (un. 1) → `34,58` (un. 100) → `38,96` (un. 200) → `43,66` (un. 300) → `44,11 MiB` (un. 320; pico `50,45 MiB`; pico consolidado **`51,68 MiB`**, zero alertas). **Observação técnica registrada:** o crescimento gradual de `~0,05 MiB/unidade` decorre do cache global de contornos/shaping em `tracedraw-text` para strings inéditas (limitado internamente por `tracedraw-text`), sinalizando que em lotes de vários milhares de nomes únicos convém reciclar cooperativamente o worker entre lotes sob a telemetria adaptativa (§4.1). |
| Gates oficiais locais e cross-target | `sh scripts/verify.sh` retornou 0 (`fmt`, `check --all-targets` incluindo `examples/phase3_benchmark.rs`, `clippy --all-targets -D warnings`, **37/37 testes `--locked`** e `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok`); `cargo deny` nos 4 alvos homologados retornou 0 sem avisos; `git diff --exit-code a1ac819 -- crates/grade-core docs/referencias deny.toml Cargo.lock` retornou 0. |
| Não executado nesta etapa | Benchmarks em máquina física de `8 GB RAM` (e experimental `4 GB`) e em Windows/macOS nativos (incluindo probe de RSS nativo Windows/macOS — hoje `sample_process_memory` retorna `None` fora de Linux sem fabricar valores), CI remota da branch `spike/eng-004-fase3-benchmarks` (push/PR pendentes), injeção de falhas/autorização comercial/reconciliação (Fase 4), SBOM e revisão jurídica (Fase 5). |

## ENG-004 — Fase 2 (spike de equivalência funcional e tipográfica)

Sessão de 11 de dezembro de 2026 na branch `spike/eng-004-fase2-equivalencia`, base `main` `d493d22` (merge do [PR #10](https://github.com/leowonidascdr/grade/pull/10) da Fase 1 após aprovação 3/3 na CI [48885458842](https://github.com/leowonidascdr/grade/actions/runs/48885458842) em Ubuntu 24.04, Windows 2022 e macOS 15 Intel), em Linux x86_64 com `rustc 1.100.1`, `cargo 1.100.1`, `cargo-deny 0.19.0` e TraceDraw `v0.60.0` (`03e60a940df1db0c940774d67c9dc8d1ef0cb3ef`). Nenhuma dependência externa nova foi adicionada ao `Cargo.lock` (apenas o vínculo dev-dependency `grade-connector-tracedraw -> tiny-skia 0.12.0` já presente no lockfile para decodificação de PNG nos testes de calibração) e `deny.toml` permaneceu inalterado. [Cartão](BACKLOG.md#eng-004--desenho-da-integração-de-produção-com-tracedraw) · [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md).

| Etapa | Verificação e resultado |
|---|---|
| TDD Red — `grade-connector-ipc` | Adicionados testes de calibração `PreviewCalibration`, sangria assimétrica (`AsymmetricBleedMm`) e staging atômico confinado (`validate_confined_output_path`/`write_atomic_confined`) em [contract_and_security.rs](../../crates/grade-connector-ipc/tests/contract_and_security.rs); `cargo test -p grade-connector-ipc --locked` falhou com código 101 (E0432/E0599) antes da implementação e passou **8/8** após implementação do contrato `0.2.0-phase2` sem avisos no Clippy. |
| TDD Red — `grade-connector-tracedraw` | Criada a suíte [phase2_equivalence.rs](../../crates/grade-connector-tracedraw/tests/phase2_equivalence.rs) (6 testes cobrindo A, C–F, H, L, M–O); executada contra o worker da Fase 1 retornou código 101 com **6/6 falhas esperadas** (`-32601` / capacidade `unverified`). |
| TDD Green — workspace completo | Após implementar [ops.rs](../../crates/grade-connector-tracedraw/src/ops.rs), atualizar [engine.rs](../../crates/grade-connector-tracedraw/src/engine.rs) e [rpc.rs](../../crates/grade-connector-tracedraw/src/rpc.rs), adicionar reserva defensiva de IDs existentes (`reserve_existing_ids`) e teste de escala mínima em `FitWidth`, `cargo test --workspace --locked` retornou 0 com **35/35 testes aprovados**: 15 em `grade-core`, 8 em `grade-connector-ipc`, 6 em `phase1_read_only.rs` e 6 em `phase2_equivalence.rs`. |
| Cobertura funcional verificada (`A, C–F, H, L, M–O`) | (1) Clonagem profunda de `Group` contendo `ClipFrame` aninhado gerou 4 `local_id` e 4 `persistent_uid` 128-bit disjuntos, preservando o original e o mestre (inclusive com `IdSource` defasado simulando conversores externos); (2) `FitToBox` com sangria assimétrica (`top 2, right 4, bottom 6, left 2 mm`) + rotação `90°` sem dupla transformação dos filhos (`COB-03`); (3) PowerClip (`ClipToMold` via `Command::PlaceInside`) preservando moldes/posições e recusando molde bitmap achatado (`-32007`); (4) Personalização de `"JOÃO ÁVILA"` e `"07"`, bloqueio de transbordamento em texto artístico e parágrafo (`-32008`), compressão horizontal `FitWidth` com recusa abaixo de `min_horizontal_scale`, recusa de bitmap achatado (`-32007`), alvo ausente (`-32005`) e alvo ambíguo (`-32006`) com rollback atômico preservando o hash em disco; (5) Prévia PNG calibrada com amostragem de pixels RGB nos pontos internos e externos ao retângulo vermelho convertidos por `PreviewCalibration::mm_to_px`; (6) Exportação confinada em `.tdraw`, `.svg`, `.pdf`, `.png` e `.cdr` v27 (`skipped_objects: 0`, `tracedraw_cdr::check::check_bytes` vazio), recusando escape de `session_dir` e preservando o SHA-256 do mestre. |
| Paridade oficial TraceDraw `v0.60.0` (CLI + MCP + pixels) | Ensaio end-to-end em `scratch/phase2-parity/verify_phase2_official.py` (clone + PowerClip + `"JOÃO ÁVILA"` + `"07"` + prévia + 5 exportações) contra os binários oficiais `v0.60.0`: **descoberto e mitigado** que `tracedraw-cli convert` grava `.tdraw` com `IdSource` defasado (corrigido defensivamente via `reserve_existing_ids`); **PNG renderizado pelo worker é bit a bit idêntico (mesmo SHA-256)** ao do `tracedraw-cli convert` a `96 DPI` (`454 × 303 px`, `px_per_mm_x = 3,7833`, `px_per_mm_y = 3,7875`); `tracedraw-cli check exported.cdr` retornou `no findings` e `tracedraw-cli info` confirmou `120,0 × 80,0 mm`, `1 layer`, `2 objects`, `skipped objects: 0`; PDF embutiu `LiberationSans` (`0` fontes restritas); `tracedraw --mcp` reabriu o `.tdraw` exportado preservando `"JOÃO ÁVILA"`, `"07"` e `clip_frame`; quadros JSON-RPC medidos: `diagnose_session` `1 234 B`, `apply_plan` `4 725 B`, `render_preview` `627 B`, `export_unit` `506–522 B`, `stderr` vazio e mestre intacto. |
| Isolamento hexagonal (`§4`), gates e cross-target | `cargo tree -p grade-core --locked` manteve apenas `unicode-normalization v0.1.25`; `cargo tree -p grade-connector-ipc --locked` manteve apenas `serde`, `serde_json`, `sha2 v0.11.3` e `thiserror` (zero TraceDraw); `git diff --exit-code d493d22 -- crates/grade-core docs/referencias deny.toml` retornou 0. `sh scripts/verify.sh` retornou 0 (35 testes `--locked`, Clippy `-D warnings`, `cargo-deny`: `advisories ok, bans ok, licenses ok, sources ok`) e `cargo deny` nos 4 alvos homologados retornou 0 sem avisos. |
| Não executado nesta etapa | CI remota da branch `spike/eng-004-fase2-equivalencia` (push/PR pendentes de autorização), abertura manual do `.cdr` exportado em CorelDRAW comercial real, benchmarks `release` com lote `300+` e telemetria de RAM (Fase 3), injeção de falhas/autorização comercial/reconciliação (Fase 4), homologação nativa Apple Silicon, SBOM e revisão jurídica (Fase 5). |

## ENG-004 — Fase 1 (spike somente leitura do worker Rust TraceDraw)

Sessão de 11 de dezembro de 2026 na branch `spike/eng-004-worker-leitura`, base `main` `118804d` (merge do [PR #9](https://github.com/leowonidascdr/grade/pull/9) com os três jobs `Verify` aprovados em `3624938`), em Linux x86_64 com `rustc 1.100.1`, `cargo 1.100.1`, `cargo-deny 0.19.0` e bibliotecas oficiais do TraceDraw pinadas em `v0.60.0` (`03e60a940df1db0c940774d67c9dc8d1ef0cb3ef`). Implementação estritamente somente leitura (`diagnose_session`, `inspect_working_copy`, `close_session`) dividida entre o contrato universal `crates/grade-connector-ipc` e o worker isolado `crates/grade-connector-tracedraw`, preservando `crates/grade-core` sem alterações nem dependências de editor. [Cartão](BACKLOG.md#eng-004--desenho-da-integração-de-produção-com-tracedraw) · [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md).

| Etapa | Verificação e resultado |
|---|---|
| `deny.toml` (aprovação individual) | Aplicadas exatamente as exceções aprovadas pelo responsável em 2026-12-11: `allow-git = ["https://github.com/tracedraw/tracedraw.git"]` (mantendo `unknown-git = "deny"`), `allow-wildcard-paths = true` (mantendo `wildcards = "deny"`), ignores temporários experimentais `RUSTSEC-2026-0192` (`ttf-parser 0.25.1`) e `RUSTSEC-2026-0206` (`rustybuzz 0.20.1`, mantendo `unmaintained = "all"` e `unsound = "all"`) e exceções nominais para `slotmap@=1.1.1`, `zlib-rs@=0.6.9` (`Zlib`), `unicode-ident@=1.0.27` e `unicode-properties@=0.1.5` (`Unicode-3.0`). A exceção aprovada para `unicode-normalization@=0.1.26` foi dispensada porque o workspace reutilizou `unicode-normalization@0.1.25` (`MIT/Apache-2.0`) já fixado em `grade-core`, mantendo `deny.toml` mínimo e sem avisos de exceção não utilizada. |
| TDD Red — `grade-connector-ipc` | Suíte [contract_and_security.rs](../../crates/grade-connector-ipc/tests/contract_and_security.rs) (6 testes cobrindo PLG-01, PLG-04, D02 e D03) compilou e falhou antes da implementação do supervisor/workspace; após implementação e refatoração (`sha2 = "0.11"` alinhado ao lockfile do workspace, canonicalização de `session_dir` e remoção de `LC_ALL` para portabilidade macOS), 6/6 testes passaram. |
| TDD Red — `grade-connector-tracedraw` | Com `src/main.rs` em stub vazio (`#![forbid(unsafe_code)] fn main() {}`), `cargo test -p grade-connector-tracedraw` compilou a suíte [phase1_read_only.rs](../../crates/grade-connector-tracedraw/tests/phase1_read_only.rs) contra TraceDraw `v0.60.0` em Rust `1.100.1` e retornou código 101 com 5/5 falhas esperadas (`UnexpectedEof`). |
| TDD Green — workspace completo | Após implementar [engine.rs](../../crates/grade-connector-tracedraw/src/engine.rs), [rpc.rs](../../crates/grade-connector-tracedraw/src/rpc.rs) e [main.rs](../../crates/grade-connector-tracedraw/src/main.rs) e adicionar o 6.º teste cobrindo `ClipFrame` (PowerClip), `.svgz` e extensão não suportada (`RPC_ERR_UNSUPPORTED_FORMAT`), `cargo test --workspace --locked` retornou 0 com **27 testes aprovados e 0 falhas** (15 `grade-core`, 6 `grade-connector-ipc`, 6 `grade-connector-tracedraw`). Todos os formatos verificados preservaram o SHA-256 do arquivo mestre (inclusive somente leitura `0444`), recusaram escape de `--session-dir`, hash divergente, arquivos corrompidos e métodos de mutação (`run_script` → `-32601`). |
| Isolamento hexagonal (`§4`) | `cargo tree -p grade-core --locked` confirmou apenas `unicode-normalization v0.1.25` (`tinyvec`, `tinyvec_macros`); `cargo tree -p grade-connector-ipc --locked` confirmou apenas `serde`, `serde_json`, `sha2 v0.11.3` e `thiserror` — zero dependências de TraceDraw, GUI ou runtime assíncrono em ambos os crates. `git diff -- crates/grade-core` vazio. |
| Quadros IPC, memória e paridade oficial (`v0.60.0`) | Ensaio comparativo em `scratch/phase1-parity` contra o pacote oficial `tracedraw-0.60.0-linux-x86_64.tar.gz` (SHA-256 verificado `feff5b0e8bdd41f311c5caeb5473715007d5f346142c9f8bb0bcc67cdf699b18`) usando fixture sintético `120 × 80 mm` com coordenadas fracionárias (`10.123456 mm`), grupo transformado e fonte inexistente (`GradeNonExistentFontXYZ`), convertido para `.tdraw` e `.cdr` (v27) por `tracedraw-cli convert`: (1) **Quadros JSON-RPC medidos** — `diagnose_session`: `1 206 B`; `inspect_working_copy`: `2 476 B` (`.svg`), `2 469 B` (`.tdraw`) e `2 105 B` (`.cdr`), muito abaixo do teto inicial de `4 MiB`, com `stderr` vazio; (2) **Memória pico (`VmHWM`)** — worker Rust (debug): `38,68–42,20 MiB` vs `tracedraw --mcp` (release): `49,32–57,47 MiB`; (3) **Paridade `.svg` e `.tdraw`** — dimensões de página, camadas e contagem de objetos idênticas ao `tracedraw-cli info` e ao `tracedraw --mcp`, com delta máximo de `0,0003754 mm` atribuível ao arredondamento de `0,001 mm` do MCP (o worker preservou `f64` completo e detectou `missing_fonts` estruturado); (4) **Achado upstream em `.cdr`** — no `tracedraw --mcp` `v0.60.0`, `tools/call open` em `.cdr` delega para `App::open_path` (`apps/tracedraw/src/app.rs:10922–10934`), que agenda leitura em thread de fundo sem `poll_opening` no loop MCP (`mcp.rs:156`), devolvendo `Untitled-1` (`210 × 297 mm`, `0` objetos) com `isError: false`; o worker Rust `grade-connector-tracedraw` abriu o mesmo `.cdr` sincronamente com paridade exata ao `tracedraw-cli info` (`120,0 × 80,0 mm`, 1 camada, 1 objeto raiz, `skipped_objects: 0`, fonte ausente identificada). |
| Gates oficiais locais e cross-target | `sh scripts/verify.sh` retornou 0 em Linux x86_64 (`cargo fmt --check`, `cargo check --all-targets --locked`, `cargo clippy --all-targets --locked -- -D warnings`, 27 testes `--locked` e `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok`). `cargo deny --target x86_64-unknown-linux-gnu --target x86_64-pc-windows-msvc --target x86_64-apple-darwin --target aarch64-apple-darwin check advisories licenses sources` retornou 0 sem avisos (`advisories ok, licenses ok, sources ok`). |
| Não executado nesta etapa | Homologação manual em Windows 10/11 e macOS (Intel/Apple Silicon — a CI do PR exercita compilação e testes automatizados em Ubuntu 24.04, Windows 2022 e macOS 15 Intel), edição/exportação/autorização comercial/telemetria consolidada (Fases 2–5) e revisão jurídica/SBOM pré-comercial. |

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

## ENG-001 — Matriz de CI

Em 2026-12-15, branch `ci/eng-001-linux-windows`, diff local sobre `cc6658a` em Linux. A asserção com Python e PyYAML sobre `jobs.verify.strategy.matrix.runner` falhou com o terceiro runner `macos-15-intel` e passou após a remoção, com exatamente `ubuntu-24.04` e `windows-2022` e o mesmo comando de verificação. Os gatilhos de PR e push em main foram preservados.

`sh scripts/verify.sh` encontrou a trava do cache RustSec em modo somente leitura na sandbox. Reexecutado com acesso ao cache, passou nos cinco gates (saída 0), mantendo avisos do cargo-deny sobre versões duplicadas. Revisão humana e CI do novo diff em PR e main pendentes.

`gh pr list` mostrou Ubuntu e Windows aprovados e macOS cancelado nos PRs #15 (354077c), #13 (396c96e) e #14 (f7cae32). A simulação par a par com `git merge-tree --write-tree` indicou conflitos em ESTADO e VERIFICACAO nos três pares, em BACKLOG entre #15 e #14 e em AGENTS.md e crates/grade-core/src/lib.rs entre #13 e #14. Conferir os módulos de ambos os lados e repetir os testes a cada atualização da base.

## ENG-003 — Projetos, planilhas e cadastros

Em 15/12/2026, na branch `feat/eng-003-projetos-planilhas` sobre `502949c`, o núcleo recebeu gestão de projetos e revisão de pendências (`PRJ-01–04`), mapeamentos por cliente e prévia de duplicados (`IMP-04`). O adaptador `grade-xlsx` lê o disco e entrega a mesma sessão usada pelo CSV. Reutiliza `zip` e `roxmltree`, já presentes no arquivo de versões, sem levar acesso ao disco para o núcleo.

### Remoção deliberada de `CAT-08` (grupos legados)

Em 15/12/2026, por solicitação expressa do responsável pelo produto, a implementação inicial de `CAT-08` (“Sem vestimenta (revisar)”) em `crates/grade-core/src/catalog.rs` e os dois testes exclusivos em `crates/grade-core/tests/legacy_groups.rs` foram removidos desta branch. Motivo: o software ainda não foi lançado e parte do zero sem dados antigos de protótipo a migrar, evitando código sem uso e retrabalho futuro em interface e persistência. O requisito permanece dispensado e não deve ser reimplementado sem nova autorização explícita do responsável.

### Evidências locais

- Os testes de projetos, importação inteligente e leitura XLSX falharam inicialmente pela ausência das APIs. A troca entre projetos revelou colisão de identidades. A criação avulsa e a criação pela lista agora usam a mesma sequência em memória.
- O teste de preenchimento de colunas esparsas falhou quando apenas células explícitas entravam na conta. O leitor passou a limitar também o retângulo materializado e o texto expandido de células.
- `cargo test -p grade-core --test projects`, `cargo test -p grade-core --test smart_import` e `cargo test -p grade-xlsx` passaram. O teste externo com XLSX sintético produzido pelo LibreOffice abriu a segunda aba, Equipe, após Vazia e importou João, número 007 (valor 7 com formato 000), tamanho M.
- Após a remoção de `CAT-08`, passaram `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**74/74 testes** aprovados) e `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`). Os 16 avisos de versões múltiplas já apareciam antes do adaptador. A verificação de dependências precisou de acesso à trava da base local do Cargo.

### Limites e retomada

- Projetos e mapeamentos vivem na sessão. D01 permanece aberta. Não há migração de arquivo nem interface gráfica neste recorte.
- D06 provisória. O cliente é localizado por texto sem distinção de caixa, acentos ou espaços repetidos. O usuário pode revisar e ajustar a proposta. Duplicados com nome ou número comparam ambos os campos, vestimenta, grupo, tamanho e variação. Quantidade não distingue linhas. A prévia compara com a lista anterior só ao acrescentar. Nunca mescla ou exclui. Homônimos sem vínculo único permanecem para revisão. Campos extras continuam pendentes.
- O leitor trata XML em UTF-8 e formatos simples de zeros. Não calcula fórmulas. Limites iniciais de 32 MiB de arquivo, 64 abas, 100 mil linhas por aba, 256 colunas e um milhão de células no total. Rever limites com amostras representativas.
- Aguardam revisão humana, CI multiplataforma e integração autorizada das branches anteriores.

## ENG-004 — Moldes, geometria e personalização

Em 15/12/2026, a branch `feat/eng-004-moldes-arte` foi aberta sobre a árvore local de projetos e planilhas, ainda com alterações sem commit. O ponto de partida tem 74 testes após a dispensa de CAT-08.

### Implementação e decisões provisórias

- MOD-01–04 e GEO-01–04. Cada vestimenta do projeto reúne peças independentes. A biblioteca conserva cópias por revisão na sessão. Aplicar uma revisão substitui a configuração da vestimenta escolhida e exige nova conferência das fontes vinculadas. A demanda identifica grupo e tamanho. A preparação distingue personalização, adaptação e ambas. GEO-03 permanece bloqueada.
- O adaptador `grade-art-source` usa a versão 0.10.9 de `sha2`, já presente no arquivo de versões, para comparar o conteúdo em disco sem alterar o mestre. Na atualização, o chamador fornece o mesmo caminho e os objetos observados. O núcleo compara página, camada, identificador e dimensões. Variações até 0,000001 mm são tratadas como ruído numérico. A identidade após edição depende de D02.
- COB-01–04. Origem física inferior esquerda, eixos para a direita e para cima, em mm. A sangria é aplicada antes do alinhamento. O recorte usa máscara de um polígono simples de até 4.096 vértices e calcula os trechos de segmentos que ficam dentro do molde. Exige vínculo e capacidade para o plano da peça. Curvas devem ser convertidas pelo adaptador. Furos e contornos compostos ficam fora deste recorte.
- ARE-01–04. A tela usa eixo vertical para baixo. Origem, escala, rotação e zoom vêm da calibração. Uma referência relativa é recalculada por tamanho e admite exceção manual da área. A resolução sinaliza dependências para revisão. D03 exige validação física no editor.
- ELE-01–04. As transformações evitam reaplicar escala aos filhos de um grupo. Objetos fundidos à imagem e conflitos de espaço geram avisos. A medição do nome é fornecida pelo chamador com a fonte efetiva. Ajustes limitados exigem prévia. D05 permanece aberta.

### Verificação local e retomada

As primeiras execuções dos testes específicos demonstraram a ausência das APIs de arte, geometria, áreas, elementos, vínculos e leitura do mestre. Durante a integração foram corrigidos o arredondamento da cobertura, o deslocamento de áreas ancoradas e o aviso de objeto protegido ausente ou fora dos limites.

- `cargo test -p grade-core --test geometry --test art --test areas --test bindings --test elements` e `cargo test -p grade-art-source --locked` exercitam 22 testes novos. O ensaio de disco altera o conteúdo sem alterar o comprimento, confirma a nova origem e detecta a remoção.
- `sh scripts/verify.sh` aprovado em Linux, **96 testes**. Formatação, compilação, análise estática e controle de dependências aprovados. Permanecem 16 avisos de versões múltiplas.
- Cenários de domínio A e C–H. A arte de 500 × 700 mm cobre 580 × 840 mm com escala 1,20 e sobra de 10 mm por lateral. O brasão fica com 80 mm de largura na área ligada à gola. Os testes de texto usam métricas sintéticas.
- Pendente revisão humana, CI multiplataforma e homologação gráfica. Não houve gravação em editor, aprovação de produção, publicação nem implementação de persistência.

## ENG-004 — Graduação proporcional explícita

Em 15/12/2026, o responsável autorizou a escala uniforme por uma dimensão em GEO-03. Essa decisão atualiza o limite anterior e mantém a graduação regional fora do escopo. A branch `feat/eng-004-graduacao-proporcional` usa a base local de moldes ainda sem commit.

- Cada peça pode registrar moldes originais por grupo e tamanho. Criar um destino preserva os anteriores. Editar selecionados ou o grupo usa a medida corrente de cada molde registrado e só aplica o lote após validar todos os resultados. A operação não estabelece um incremento entre tamanhos.
- A largura usa X e a altura usa Y. Aceita mm, cm, vírgula ou ponto, parênteses, quatro operações e percentuais relativos. Exemplo — `Xmm + 2cm` altera 500 × 700 mm para 520 × 728 mm. `+20%` amplia as duas dimensões em 20%. A origem do desenho é o canto inferior esquerdo dos limites físicos.
- O plano conserva a escala do contorno, a posição da marca, sua altura física e o texto de destino com sufixo configurável. A altura permanece fixa por opção de legibilidade. A verificação de espaço requer largura fornecida pelo editor. A gravação e substituição das curvas de letras no documento, a interface e a homologação gráfica ainda estão pendentes.
- Referência em leitura — `moldes.cdr`, com SHA-256 idêntico antes e depois. A cópia SVG temporária do LibreOffice mostrou 40 contornos e 39 com caminhos separados para a identificação. Uma manga longa preta entre M e GG não mostrou marca separada. Em uma série, os limites aproximados de M e G foram 545,29 × 749,52 e 565,29 × 769,51 mm. Não se inferiu uma regra universal a partir desses limites. Não foram incorporados arquivos do cliente ao repositório.
- Verificação — `cargo test -p grade-core --test grading` falhou inicialmente pela ausência do módulo. Um ensaio de reposicionamento revelou arredondamento na conversão inversa da marca. A posição editada passou a ser armazenada em mm do destino. Os testes de graduação e de expressões passaram, assim como `sh scripts/verify.sh` no Linux, com 115 testes. Revisão humana e CI remota pendentes.

## ENG-004 — Identificação por grupo

Em 15/12/2026, o núcleo passou a usar prefixo e sufixo opcionais por grupo de tamanhos. A configuração do grupo tem precedência. Sem configuração, o molde graduado conserva o sufixo individual anterior. Os identificadores novos de tamanho incluem o grupo para impedir que a seleção de M em um grupo seja aceita em outro.

- A importação na sessão comum de CSV e XLSX associa MBL a M com sufixo BL quando há uma única correspondência na vestimenta. Grupo explícito restringe a busca. Códigos desconhecidos, conflitantes ou ambíguos ficam para revisão. A demanda usa o tamanho cadastrado. A preparação consulta a configuração atual mesmo após importar.
- `cargo test -p grade-core --test group_labels` inicialmente falhou pela ausência da configuração e do campo de impressão. Os três testes passaram após a integração, incluindo mudança em lote, seleção cruzada, associação posterior e atualização da impressão. `sh scripts/verify.sh` aprovado em Linux com 118 testes.
- Revisão humana, CI remota e teste gráfico pendentes. Não houve alteração de arquivo-mestre nem configuração automática de clientes.
## ENG-004 — Fase 4, ordenação e recuperação por IPC

Ensaio de 14 de dezembro de 2026 no i7-7500U, Linux Mint 22.3, quatro processadores lógicos e 8 GB. Os dados são sintéticos. Nenhum arquivo de cliente foi usado.

### Reprodução

Executar a partir da raiz com Rust fixado, Python 3 e Pillow no Linux. Usar um diretório de saída novo. Para medir só o Rust, passar `--no-turbo`. Para incluir libjpeg-turbo, instalar `cjpeg` no PATH ou definir CJPEG com caminho absoluto.

```sh
cargo build --locked --example tracedraw_lab_worker --example ipc_recovery --bin grade-connector-tracedraw
sh scripts/test_recovery.sh
cargo test --locked --example roster_batch
cargo build --locked --release --example roster_batch
python3 scripts/roster_compare.py ../grade-benchmarks/novo-lote
cargo run --locked --release --example codec_inputs -- ../grade-benchmarks/novos-rasters
```

O benchmark da fase 3 agora requer também `cargo build --release --locked --example tracedraw_lab_worker`. O exemplo de laboratório substitui a autorização comercial por uma verificação de sessão e sequência para testes. Não distribuir esse executável.

### Integridade e autorização

O ensaio de três PDFs usa SQLite em WAL com synchronous FULL e o worker de laboratório via IPC. Marca cada operação antes do envio, guarda o resultado com SHA-256 e só descarta o BLOB depois de verificar e sincronizar o arquivo. O script pausa após persistir a segunda unidade, retoma, confere uma nova execução sem worker, simula adulteração e confirma o bloqueio de operação incerta após recusa comercial. O teste com GRADE_ISOLATE_NETWORK=1 também concluiu no Linux. O isolamento usa unshare, depende de permissão e é opcional. A validação de caminhos e identidades não substitui uma sandbox de arquivos contra processos hostis com o mesmo usuário.

A política comum usa ed25519-dalek para verificar a assinatura e rustix para CLOCK_BOOTTIME no Linux. Há testes de expiração, revogação, mudança de boot e repetição de comando por sessão. A primeira verificação acusou RUSTSEC-2026-0620 em curve25519-dalek 4.1.3. A atualização para ed25519-dalek 3.0.0 trouxe curve25519-dalek 5.1.0 sem exceção no cargo-deny. Faltam emissão, armazenamento confiável, relógios das outras plataformas e definição dos identificadores de operação e idempotência no contrato. A autorização das duas camadas ainda depende dessa integração. O worker de produção recusa edição, prévia e exportação.

### Planejamento do lote

O modelo único usa 45 elementos de padrão, duas caixas de texto e três escalas absolutas. Dos 500 registros intercalados, 48 têm ÁVILA e 007, 60 têm MÁRIO e 14 desses têm 014. Os outros 392 têm nomes distintos. O planejador compara ordem de entrada, ordenações por nome e número e percursos gulosos com índices em árvore. Alinha tamanhos dentro dos grupos quando a chave secundária é única. O custo prioriza alterações textuais, depois ajustes de tamanho e depois renderizações. Complexidade O(n log n) com espaço O(n) para chaves de comprimento limitado. Aplicar separadamente por revisão, tipografia e perfil de saída compatíveis.

A primeira atribuição conta dois campos. Cada par distinto exige ao menos uma alteração e cada componente conexo do grafo nome–número exige mais uma. Neste lote, 440 pares e 100 componentes dão o limite de 540. A heurística o alcançou, sem garantia de ótimo geral. O teste de alinhamento passou de 12 para 5 ajustes de tamanho em 12 linhas com 14 atribuições de texto. O ensaio mede comandos de edição, sem busca automática de tamanho de fonte.

### Codificação isolada

Medianas de três imagens por resolução, RGB 4:4:4, qualidade 90. A referência de PSNR é o raster antes da compressão. A CPU mediana por imagem a 96 e 300 DPI foi de 25,74 e 234,29 ms com image 0.25.10, 5,81 e 47,75 ms com cjpeg 2.1.5 e 19,16 e 127,91 ms com ImageMagick 6.9.12-98 Q16. O PSNR foi respectivamente 44,32/46,14, 44,35/46,16 e 44,25/46,02 dB. Contra o JPEG nativo, cjpeg alterou 11,14% e 5,68% dos pixels, com diferenças máximas de 15 e 17 níveis por canal. Mantido o Rust por padrão. Avaliar licença, fidelidade visual, cores e impressão em amostras reais antes de adotar outro codificador.

### Lote completo a 96 DPI

O executável de laboratório usa o núcleo TraceDraw diretamente. Cada posição original tem um arquivo e um registro SQLite. Só a última imagem fica disponível para reutilização entre entradas idênticas consecutivas. O lote inclui renderização, codificação, decodificação de controle e gravação com sincronização. A verificação independente dos 1.500 arquivos pelo Pillow ocorre depois da medição. O tempo de CPU soma usuário e sistema do processo e dos filhos aguardados. O monitor Python fica fora da conta.

| Ordem e codificador | Nome | Número | Tamanho | Rasters | Tempo (s) | CPU (s) | CPU/unidade (ms) | CPU total disponível | RSS somado máximo (MiB) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Original, image | 500 | 498 | 364 | 500 | 25,03 | 22,41 | 44,82 | 22,39% | 51,81 |
| Agrupada, image | 394 | 146 | 253 | 444 | 23,72 | 20,05 | 40,10 | 21,13% | 50,14 |
| Agrupada, cjpeg | 394 | 146 | 253 | 444 | 17,13 | 13,70 | 27,40 | 20,00% | 97,52 |

Primeira passagem com amostragem de RSS. Planejar a ordem levou 1,34 ms. Todos os 500 hashes agrupados em Rust conferiram por ID com os originais. Com cjpeg os 500 hashes foram diferentes, mantendo dimensões e 4:4:4. A soma de RSS pode incluir as mesmas páginas em mais de um processo. A segunda passagem, com a dependência de assinatura atualizada, lê também PSS via /proc. O monitor espera 3 ms entre coletas. As leituras são sequenciais, podem perder filhos curtos e afetam o tempo decorrido. Cada passagem usou a mesma ordem de modos. São medições exploratórias, sem inferência estatística.

| Segunda passagem | Tempo (s) | CPU (s) | CPU/unidade (ms) | RSS somado máximo (MiB) | PSS somado máximo (MiB) |
|---|---:|---:|---:|---:|---:|
| Original, image | 27,53 | 22,89 | 45,77 | 50,18 | 48,04 |
| Agrupada, image | 30,99 | 20,72 | 41,44 | 49,97 | 47,71 |
| Agrupada, cjpeg | 17,38 | 14,03 | 28,05 | 48,80 | 44,93 |

A segunda passagem confirmou os hashes nativos. Houve 650 amostras válidas de PSS com filho. O pico de RSS da primeira passagem com cjpeg não se repetiu e sua causa permanece incerta. O agrupamento reduziu o trabalho de CPU em 10,6% e 9,5%, com tempos de parede em sentidos opostos. Com cjpeg a economia de CPU sobre o original foi de 38,9% e 38,7%. Repetir com ordem alternada e arquivos reais antes de estimar capacidade. Os relatórios locais estão em `../grade-benchmarks/{roster-run,roster-pss}/report.json` e `../grade-benchmarks/codec/RESULTADOS.md`.

Após a atualização, `sh scripts/verify.sh` passou com 60 testes, formatação, check, Clippy e cargo-deny, mantendo avisos de versões duplicadas. Os dois testes explícitos do exemplo roster_batch e o script de recuperação passaram. Revisão humana e CI remota pendentes.

## ENG-004 — TurboJPEG no processo de laboratório

Em 14 de dezembro de 2026, foi adicionada a opção `lab-turbo` para o exemplo `roster_batch`. A integração usa a API Rust segura de turbojpeg 1.6.0 e turbojpeg-sys 1.2.0 com libjpeg-turbo 3.1.0 compilada pelo CMake com SIMD. Há um compressor por lote. No Linux x86-64, a compilação opcional requer compilador C, Make, CMake e NASM. O comparativo requer Pillow e cjpeg 2.1.5 no PATH ou CJPEG absoluto. Os pacotes auxiliares deste ensaio foram extraídos localmente após verificação de SHA-256. A configuração padrão dispensa a nova biblioteca. Revisar a distribuição do código C e respectivas licenças antes de qualquer adoção em produção.

### Reprodução

```sh
cargo build --locked --release --example roster_batch --features lab-turbo
export CJPEG="$(command -v cjpeg)"
cargo test --locked --release --example roster_batch --features lab-turbo -- --include-ignored
python3 -B scripts/test_roster_compare.py
python3 scripts/roster_compare.py ../grade-benchmarks/tj3-a --direct
python3 scripts/roster_compare.py ../grade-benchmarks/tj3-b --direct --reverse
```

Usar diretórios novos. O teste opcional alterna 96, 300 e 96 DPI em um modelo com 245 elementos de padrão. Compara os pixels RGB com o CLI usando DCT inteira. O teste Python aceita diferenças no cabeçalho de densidade e rejeita alteração de pixels, dimensões, subamostragem, quantização e truncamento. Isso verifica a imagem decodificada. A interpretação de perfis de cor, densidade de impressão e EXIF em arquivos reais ainda requer homologação.

O modo direct inicialmente era recusado pelo executável e o teste Python falhou antes da implementação de compare_jpeg. O primeiro protótipo, com turbojpeg 0.5.4 e a API 2.1.5, falhou na comparação do primeiro jogador. A transformação rápida padrão da API antiga difere da configuração inteira do CLI. Observamos diferenças máximas RGB de 16, 11 e 17 nesse arquivo. A versão 3.1.0 usa a transformação precisa por padrão na API tj3. Os resultados do protótipo descartado ficam fora da tabela.

### Duas rodadas com amostragem de memória

Cada coluna mostra a rodada na ordem da tabela e a rodada inversa. Em cada modo foram gravados 500 JPEGs a 96 DPI, qualidade 90 e 4:4:4. O tempo de CPU inclui subprocessos aguardados. O PSS soma amostras sequenciais dos processos e não captura necessariamente picos breves.

| Modo | Tempo (s) | CPU (s) | Pico PSS (MiB) | Codificação (s) | Persistência (s) |
|---|---:|---:|---:|---:|---:|
| Original Rust | 26,96 / 25,64 | 23,50 / 23,40 | 47,99 / 47,92 | 12,72 / 12,50 | 7,54 / 6,38 |
| Agrupado Rust | 25,09 / 23,25 | 21,02 / 20,81 | 47,62 / 46,94 | 11,41 / 11,09 | 7,90 / 6,30 |
| Agrupado cjpeg | 16,04 / 16,81 | 13,87 / 13,85 | 46,11 / 46,21 | 3,73 / 3,74 | 6,63 / 7,47 |
| Agrupado direto | 15,41 / 14,20 | 11,90 / 11,98 | 46,48 / 48,08 | 2,05 / 2,10 | 7,44 / 6,14 |

As duas rodadas confirmaram 500 hashes iguais entre os modos Rust e 500 entre cjpeg e direto por rodada. A referência para o modo direto é o cjpeg. O JPEG do Rust permanece diferente. O PSS do modo direto foi ligeiramente superior ao do CLI. A comparação inclui versões distintas de libjpeg-turbo e o custo de transportar o RGB e abrir 444 processos no modo CLI.

No modo direto, as demais etapas levaram 2,65 / 2,71 s para renderizar, 1,07 / 1,05 s para converter RGBA em RGB, 2,07 / 2,05 s para decodificar e conferir dimensões, 27 / 26 ms para editar texto e 19 / 20 ms para alterar escala. O desenho das letras está na renderização. A persistência inclui hash, SQLite, criação, releitura e sincronização. Os cronômetros de etapa medem tempo decorrido e não incluem inicialização, limpeza e amostragem de pressão de memória.

### Controle sem monitor de memória

O monitor disputa processamento com a aplicação. A CPU do monitor Python não entra na soma do processo medido. Para reduzir esse viés, o modo `--no-monitor` aguarda o término sem consultar /proc e registra valores de memória nulos. As rodadas extras alternam a ordem do par. Ordem, temperatura e variação do armazenamento ainda podem afetar os tempos. Os dados não isolam o efeito causal do monitor.

Neste computador, para reproduzir com os auxiliares locais, executar a partir da raiz do Grade antes da compilação e dos ensaios, em um shell dedicado.

```sh
export PATH="$PWD/../grade-benchmarks/tj-build/usr/bin:$PATH"
export LD_LIBRARY_PATH="$PWD/../grade-benchmarks/tj-build/usr/lib/x86_64-linux-gnu"
export CJPEG="$PWD/../grade-benchmarks/tj/usr/bin/cjpeg"
python3 scripts/roster_compare.py ../grade-benchmarks/tj3-c --pair --no-monitor
python3 scripts/roster_compare.py ../grade-benchmarks/tj3-d --pair --no-monitor --reverse
python3 scripts/roster_compare.py ../grade-benchmarks/tj3-e --pair --no-monitor
```

| Rodada sem monitor | Tempo cjpeg / direto (s) | CPU cjpeg / direto (s) | Codificação cjpeg / direto (s) | Persistência cjpeg / direto (s) |
|---|---:|---:|---:|---:|
| C | 21,14 / 14,98 | 14,83 / 12,12 | 4,16 / 2,19 | 10,45 / 6,44 |
| D | 13,55 / 14,75 | 13,18 / 11,29 | 3,12 / 1,90 | 5,16 / 7,57 |
| E | 15,96 / 13,80 | 13,29 / 11,49 | 3,14 / 1,93 | 7,53 / 6,47 |

A razão das medianas sem monitor indica redução de 7,5% no tempo, 13,6% na CPU e 38,5% na etapa de codificação. O tempo de sistema mediano passou de 1,73 para 0,82 s. Entre as cinco comparações, a CPU caiu em todas, o tempo total caiu em quatro e todos os 2.500 pares de arquivos por ID tiveram SHA-256 idêntico. São repetições da mesma planilha sintética. A variação da persistência superou o ganho da codificação na rodada D. Medir a gravação por subetapa antes de mudar a política de durabilidade.

Passaram `sh scripts/verify.sh` (60 testes), os três testes do exemplo com a opção ligada, os dois testes Python, Clippy com lab-turbo e `cargo deny --all-features check` com avisos de versões duplicadas. O primeiro Clippy opcional não encontrou CMake. A repetição com PATH local passou. Relatórios locais em `../grade-benchmarks/tj3-{a,b,c,d,e}/report.json`. Pendentes revisão humana, CI remota e amostras reais.

## ENG-004 — Primeiro CDR real e custo de persistência

Linux, 14 de dezembro de 2026. Não versionar o desenho, as fontes, os dados do cliente ou suas saídas. O original foi copiado e conferido por SHA-256. O arquivo tinha uma página com quatro peças fora dos limites do papel. Usamos a caixa do objeto das costas, com 32 pares de nome e número fictícios. Não houve objetos reportados como ignorados. O importador manteve um contorno como desenhado por não localizar o objeto ou os passos. Há textos repetidos em grupos, portanto o exemplo exige dois textos superiores visíveis, desbloqueados, de um só trecho, únicos na área e com fontes disponíveis. A edição conserva o centro horizontal e rejeita largura superior a 72% da caixa como limite experimental. Validar visualmente o contraste do nome e a equivalência com o editor de origem.

### Reprodução no laboratório Linux

Usar o ambiente de compilação opcional acima. As variáveis CDR, CSV, PANEL e OUT apontam respectivamente para uma cópia local, uma lista UTF-8 simples com cabeçalho `Nome;Numero`, o nome do objeto do molde e uma pasta local existente com espaço para os ensaios. O exemplo assume os textos iniciais NOME e 10. Cada saída requer diretório novo.

```sh
cargo build --release --locked --features lab-turbo --example cdr_batch --example persistence
sh scripts/test_persistence.sh
exe=target/release/examples/cdr_batch
/usr/bin/time -v "$exe" "$CDR" "$CSV" "$OUT/base" "$PANEL" blob 1
/usr/bin/time -v "$exe" "$CDR" "$CSV" "$OUT/files" "$PANEL" files 8
/usr/bin/time -v "$exe" "$CDR" "$CSV" "$OUT/cache" "$PANEL" files 8 "$OUT/base"
target/release/examples/persistence recover "$OUT/cache"
python3 scripts/compare_persistence.py "$OUT/base" "$OUT/replay"
```

O último argumento opcional ativa o ensaio de fundo fixo com uma referência completa por ID. O primeiro protótipo sobrepunha uma camada de texto transparente e falhou na primeira comparação. Desenhar contornos diretamente sobre a base ainda divergiu. A versão final usa trajetórias e cores do TraceDraw, preenchimento sólido e faixas com alinhamento e margem de 16 linhas, como o renderizador fixado para objetos sem desfoque. A comparação byte a byte ocorre antes de aceitar cada JPEG. O método pode alterar a ordem de pintura. Fica restrito ao teste com referências. Sem o argumento é feita renderização completa. A conferência valida a equivalência com a versão importada pelo TraceDraw, sem certificar impressão ou igualdade com o CorelDRAW.

### Recuperação e limites

A medição isolada reproduz os mesmos JPEGs em ordem direta e inversa, conferindo hashes e reabrindo o banco a cada rodada. O modo blob grava os bytes no WAL e os descarta na confirmação. O modo files mantém um JPEG por vez durante a preparação, verifica a releitura e sincroniza o temporário no mesmo diretório privado. Depois da sincronização do diretório, grava os hashes pendentes numa transação SQLite FULL. Verifica cada temporário novamente, publica via renameat2 com NOREPLACE usando rustix e confirma o grupo só após nova sincronização do diretório. A dependência de desenvolvimento rustix habilita essa operação no Linux sem código inseguro local.

A publicação é atômica por arquivo. Consumidores devem consultar o estado confirmado no banco para observar o grupo. A recuperação reconcilia registros existentes, sem refazer renderizações. Conflitos, órfãos anteriores ao diário e lotes com linhas ainda não registradas exigem revisão. O ensaio cobre saída abrupta após staging, após o primeiro arquivo, após sincronização do diretório e após confirmação, retomada repetida e recusa de corrupção. Não simula perda física de energia. A persistência do produto e os gates comerciais continuam separados deste laboratório.

### Resultados locais

32 JPEGs distintos das costas em 2.276 × 3.082, escala de renderização de 96 DPI, qualidade 90 e 4:4:4. O XLSX foi conferido contra o CSV. Os 32 arquivos foram idênticos por ID em todas as seis execuções cronometradas e na referência. Nas prévias de 16 DPI da primeira linha, as diferenças se restringiram à região do nome e do número nas costas. A miniatura interna do CDR difere da prévia TraceDraw na bermuda, que exibe um algarismo adicional. Revisão visual pendente.

| Desenho e persistência | Tempo total (s) | CPU usuário + sistema (s) | RSS máximo (MiB) | Persistência (s) |
|---|---:|---:|---:|---:|
| Completo, blob 1 | 41,89 | 136,17 | 357,5 | 0,711 |
| Completo, files 8 | 44,33 | 144,64 | 336,6 | 0,502 |
| Completo, files 8, repetição | 42,02 | 136,92 | 332,6 | 1,068 |
| Fundo fixo, files 8 | 6,33 | 7,78 | 327,2 | 2,703 |
| Fundo fixo, files 8, repetição 1 | 4,05 | 7,76 | 318,0 | 0,392 |
| Fundo fixo, files 8, repetição 2 | 4,26 | 8,18 | 320,7 | 0,398 |

O tempo de processo inclui abertura, duas prévias e, no cache, leitura das referências já geradas. A geração prévia dessas referências fica fora do tempo de cache. A repetição completa gastou 39,12 s renderizando e 1,15 s na preparação e compressão JPEG. No cache a renderização levou 1,83–2,00 s incluindo o fundo. No primeiro ensaio de cache o sync dos arquivos consumiu 2,43 s. A carga do disco variou substancialmente.

No replay isolado, medianas de seis rodadas por série e modo, excluindo a leitura dos JPEGs de entrada. O fim da série 1 coincidiu com outro teste. A série 2 foi repetida separadamente. A CPU inclui leitura, abertura e fechamento do processo de replay. Os blocos são contadores de saída de getrusage, sem inferência sobre a escrita física no dispositivo.

| Persistência | Série 1 (ms) | Série 2 (ms) | CPU série 2 (ms) | Blocos de saída série 2 |
|---|---:|---:|---:|---:|
| blob 1 | 674 | 1.657 | 333 | 70.840 |
| blob 8 | 1.662 | 1.600 | 334 | 89.352 |
| files 1 | 525 | 568 | 279 | 33.320 |
| files 8 | 440 | 395 | 274 | 32.424 |

Agrupar BLOBs não trouxe melhora consistente. Com files 8, as medianas das transações de staging e de confirmação na segunda série foram 7,2 e 7,3 ms. O sync dos arquivos ficou em 112,9 ms e a verificação em 168,0 ms. O modo files 8 reduziu o volume contabilizado de escrita em 54% ante blob 1. A vantagem é experimental e não elimina pausas do disco. Dados locais em `../grade-benchmarks/arte` fora do Git.

Passaram `sh scripts/verify.sh` (60 testes), Clippy adicional com lab-turbo, o roteiro de falhas, a rejeição deliberada de referência JPEG errada e a verificação de todos os hashes. O Cargo ainda avisa que a dependência opcional turbojpeg é usada apenas nos exemplos. Permanecem pendentes CI, revisão humana, mais arquivos, validação de impressão e integração comercial.

## ENG-004 — Invalidação seletiva e 500 combinações no CDR real

Em 14 de dezembro de 2026 no mesmo Linux de 8 GB. Os dados permanecem fora do Git em `../grade-benchmarks/serie500`. Foram combinados 32 nomes e 32 números já renderizados. A planilha de 500 pares únicos agrupa os nomes e alterna o sentido dos números a cada grupo de 16. É um caso favorável ao reaproveitamento. Não houve mudança de tamanho de molde.

O painel automático exige um objeto nomeado que contenha os centros de NOME e de um número de um a três dígitos. Aceita caixas coincidentes, rejeita áreas concorrentes e campos ambíguos. Os textos devem estar visíveis, desbloqueados, no primeiro nível e com um trecho cada. Com a opção de cache, mantém uma base por execução, que não é reutilizada entre revisões, fontes, resoluções ou painéis. Cada alteração invalida as faixas tocadas pelas caixas anterior e nova, com margem. As faixas afetadas recompõem todos os textos sobre a base original. O detector não cobre modelos arbitrários. Os limites visuais da importação anterior permanecem.

### Ensaios

| Lote | Tempo total | CPU | Pico RSS | Renderização | JPEG | Persistência |
|---|---:|---:|---:|---:|---:|---:|
| 500 a 96 DPI, seis conferências integrais | 43,05 s | 56,87 s | 386,7 MiB | 5,31 s | 18,19 s | 11,42 s |
| 500 a 96 DPI, comparação com primeira saída por ID | 37,35 s | 32,66 s | 320,1 MiB | 5,33 s | 18,64 s | 12,57 s |

A primeira rodada inclui 7,39 s de controles integrais de pixels nas linhas 1, 100, 200, 300, 400 e 500. A segunda leu os JPEGs da primeira e reproduziu os 500 hashes. As 11 amostras internas de RSS da repetição (linha 1 e múltiplos de 50) indicaram 188,5 MiB. Não houve crescimento nessas leituras, que não medem picos entre linhas. Foram 502 edições de campos e 1.003 faixas compostas de 2.000 possíveis em quatro núcleos lógicos. A sincronização de arquivos somou 6,54 s e 7,04 s.

O verificador independente separou as imagens de 2.276 × 3.082 na linha 960, entre nome e número e alinhada aos blocos 8 × 8 do JPEG 4:4:4. Comparou todos os pixels decodificados com as regiões dos 32 JPEGs da renderização integral anterior, por nome acima e por número abaixo. Os 500 resultados RGB foram distintos e coincidentes com as referências regionais. Esse método exige zonas independentes e não substitui 500 renderizações integrais. O tempo dessa conferência externa não integra a tabela.

| Três linhas | Dimensões | Tempo completo / cache | CPU completo / cache | Pico RSS completo / cache |
|---|---|---:|---:|---:|
| 150 DPI | 3.557 × 4.815 | 9,97 / 4,12 s | 33,02 / 12,42 s | 736,7 / 706,3 MiB |
| 300 DPI | 7.113 × 9.629 | 39,19 / 16,37 s | 133,45 / 47,96 s | 2.578,2 / 2.541,3 MiB |

As seis imagens de alta resolução conferiram byte por byte com as versões completas. O renderizador de página com área explícita evita o corte da prévia em 8.192 pixels. A opção --dpi grava também a densidade JFIF, verificada com Pillow. A omissão preserva o cabeçalho anterior. O pico de 300 DPI continua relevante. A política experimental limita o grupo a 8, 3 ou 1 nesta arte e recusa a operação quando dez rasters RGBA mais 384 MiB excederiam 75% da memória disponível do host. É uma estimativa, sem garantia de alocação nem leitura de limites de contêiner. O teste com GRADE_LAB_AVAILABLE_MIB=3200 recusou 300 DPI antes de criar a pasta. O limite só reduz a disponibilidade observada.

### Reprodução

Usar o ambiente e as variáveis do ensaio anterior. CSV500 é a planilha em CSV, CSV3 contém três linhas, CSV32 contém os 32 pares originais e REF32 aponta para as respectivas renderizações completas. OUT deve ter espaço livre e os subdiretórios de saída devem ser novos.

```sh
cargo build --release --locked --features lab-turbo --example cdr_batch --example persistence
cargo test --release --locked --features lab-turbo --example cdr_batch
exe=target/release/examples/cdr_batch
/usr/bin/time -v "$exe" "$CDR" "$CSV500" "$OUT/lote" auto files 8 --dpi 96 --sampled
/usr/bin/time -v "$exe" "$CDR" "$CSV500" "$OUT/repeat" auto files 8 --dpi 96 "$OUT/lote"
python3 scripts/check_cdr_regions.py "$CSV32" "$REF32" "$CSV500" "$OUT/lote" --split 960 --dpi 96
for dpi in 150 300; do
    "$exe" "$CDR" "$CSV3" "$OUT/ref$dpi" auto files 8 --dpi "$dpi"
    "$exe" "$CDR" "$CSV3" "$OUT/cache$dpi" auto files 8 --dpi "$dpi" "$OUT/ref$dpi"
done
sh scripts/test_persistence.sh
python3 scripts/stress_persistence.py
```

O teste de estresse limita o tamanho de arquivo do processo filho a 128 KiB para provocar escrita parcial. Também interrompe o processo com SIGKILL após a primeira confirmação, enquanto aguarda a segunda entrada, e testa um link de destino conflitante. Não simula perda de energia ou esgotamento físico de disco. A produção continua bloqueada até os gates aplicáveis.

Passaram sh scripts/verify.sh com 60 testes, quatro testes do exemplo, Clippy com lab-turbo, os dois roteiros de falhas, a rejeição deliberada de uma referência errada e a regressão das 32 saídas antigas. Permanece o aviso do Cargo sobre turbojpeg usado apenas nos exemplos. O hash do CDR original conferiu com a cópia após os ensaios. Pendentes CI e revisão humana.

## ENG-004 — RAM da base, persistência paralela e faixas JPEG

Em 14 de dezembro de 2026, mesmo CDR, painel das costas e planilhas da seção anterior. Uma execução por configuração no Linux de 8 GB. Medidas exploratórias em release com /usr/bin/time -v, CPU de usuário mais sistema e pico RSS do processo inteiro. Os dados privados ficam em `../grade-benchmarks/pipeline`, fora do repositório. As opções são exclusivas dos exemplos de laboratório.

### 500 combinações a 96 DPI

| Configuração | Total | CPU | Pico RSS | JPEG | Persistência |
|---|---:|---:|---:|---:|---:|
| files | 40,88 s | 56,46 s | 386,2 MiB | 17,74 s | 9,76 s |
| pipeline | 37,69 s | 58,35 s | 392,2 MiB | 18,46 s | 12,03 s |
| pipeline e --strips | 27,11 s | 49,05 s | 385,4 MiB | 8,91 s | 10,26 s |

Todos usaram cache de renderização, grupos de oito e seis conferências integrais de RGBA contra o renderizador nativo (7,24 a 7,56 s incluídos). O tempo JPEG inclui a conferência de opacidade. Em pipeline um único gravador recebe o JPEG por canal sem fila. O produtor pode trabalhar na próxima unidade durante a persistência, sem enviar o raster. A duração das etapas sobrepostas não é aditiva. O custo de sincronizar e conferir os arquivos permanece. SQLite continua em WAL e synchronous=FULL. As amostras de RSS da terceira rodada oscilaram entre 137 e 285 MiB após a codificação, com 241 MiB na última unidade. Isso não exclui crescimento em trabalhos mais longos.

O cache por trabalho guarda uma varredura comprimida por faixa de 128 linhas. O primeiro quadro preenche todas. Depois, a união das caixas antigas e novas dos textos, com margem de dois pixels, seleciona as faixas a substituir. Houve 7.692 reutilizações e 4.808 codificações. O montador aceita apenas a saída local baseline 4:4:4 do TurboJPEG com tabelas estáveis, qualidade 90 e geometria fixa. Insere DRI antes do SOS e alterna RST0 a RST7 entre faixas. O arquivo muda de hash. Alterações de fonte, perfil, efeitos ou geometria exigem nova validação.

### Três unidades a 300 DPI

O perfil files com cache atingiu 2.543 MiB durante a renderização inicial da base pelo TraceDraw. Após essa chamada o RSS era de 468 MiB e após o primeiro JPEG, 733 MiB. Cada raster RGBA de 7.113 × 9.629 ocupa 261,3 MiB. Os três JPEGs convencionais somaram 8,17 MiB em disco.

Com pipeline e --serial-bands, uma faixa por vez usa as mesmas origens e margens da renderização paralela desse molde sem desfoque. O pico caiu para 854 MiB e o tempo passou de 14,24 para 27,97 s (CPU de 44,51 para 28,86 s). A renderização passou de 12,35 para 26,17 s. Ambas as rodadas usaram grupos de uma unidade e conferência byte a byte. A opção exige diretório de referência. O limite conservador de admissão por memória disponível permanece. Não foi ensaiado o uso em uma máquina com apenas 1 GiB de RAM.

Com as duas opções juntas, o pico até a primeira codificação foi de 856 MiB. O processo completo chegou a 1.039 MiB com a verificação de duas imagens RGB decodificadas em memória. Essa rodada levou 29,58 s, incluindo a comparação RGB, com 0,74 s de codificação e 78 de 228 faixas reaproveitadas. A comparação convencional por bytes leva menos trabalho, portanto os tempos totais dessas validações não são diretamente comparáveis.

### Reprodução

Usar as variáveis da seção anterior e diretórios novos. Medir cada chamada de geração com /usr/bin/time -v. Executar recover para cada diretório gerado. A referência de 500 é o lote já conferido por regiões.

```sh
cargo build --offline --locked --release --example cdr_batch --example persistence --features lab-turbo
exe=target/release/examples/cdr_batch
for mode in files pipeline; do
    "$exe" "$CDR" "$CSV500" "$OUT/$mode" auto "$mode" 8 --dpi 96 --sampled
done
"$exe" "$CDR" "$CSV500" "$OUT/strips" auto pipeline 8 --dpi 96 --sampled --strips
"$exe" "$CDR" "$CSV3" "$OUT/peak" auto files 8 --dpi 300 "$OUT/ref300"
"$exe" "$CDR" "$CSV3" "$OUT/slim" auto pipeline 8 --dpi 300 "$OUT/ref300" --serial-bands
"$exe" "$CDR" "$CSV3" "$OUT/slimjpg" auto pipeline 8 --dpi 300 "$OUT/ref300" --serial-bands --strips
for name in files pipeline strips peak slim slimjpg; do "$exe" recover "$OUT/$name"; done
python3 scripts/check_jpeg_strips.py "$OUT/lote" "$OUT/strips"
python3 scripts/check_jpeg_strips.py "$OUT/ref300" "$OUT/slimjpg"
sh scripts/test_persistence.sh
python3 scripts/stress_persistence.py
sh scripts/verify.sh
cargo clippy --offline --locked -p grade-connector-tracedraw --all-targets --features lab-turbo -- -D warnings
cargo test --offline --release --locked --features lab-turbo --example cdr_batch
```

Os dois lotes convencionais de 500 reproduziram todos os bytes da referência. Pelo Pillow 10.2.0, os 503 JPEGs com faixas comprimidas reproduziram todos os pixels RGB, dimensões, densidade, amostragem 4:4:4 e quantização das respectivas referências. O comparador rejeitou uma troca deliberada. Os 500 JPEGs ocuparam 255.808.361 bytes convencionais e 255.794.458 bytes com faixas. O SHA-256 do CDR original conferiu com a cópia.

Passaram 60 testes do workspace, seis do exemplo, Clippy, cargo deny e os roteiros de falhas com interrupção, colisão, escrita parcial e falha do produtor. Persistem avisos de versões duplicadas e de turbojpeg usado somente em exemplos. Pendentes CI, revisão humana e ensaios em outros moldes. Para reverter os modos experimentais, usar files sem as duas opções.

## ENG-004 — Renderização contínua e paralelismo limitado

Ensaio de 14 de dezembro de 2026 no mesmo Linux com quatro CPUs disponíveis. O modo experimental `--stream N` do exemplo cdr_batch requer referência JPEG previamente segmentada e validada. N limita a concorrência da renderização da base de 1 a 4, sem mudar a geometria das faixas do TraceDraw. Cada grupo produz as faixas na ordem do documento. O exemplo compõe sobre branco e guarda a base sem texto por faixa com DEFLATE rápido, via flate2 já presente. As margens e origens são preservadas ao aplicar os textos.

Um buffer RGBA de até 128 linhas reúne as partes que cruzam uma emenda antes da codificação JPEG. Nas próximas unidades, só as faixas de base necessárias para reconstruir os segmentos JPEG alterados são descomprimidas. O gravador recebe o JPEG completo e mantém os mesmos checkpoints. O processo dispensa os dois rasters integrais persistentes. Ainda há superfícies temporárias no renderizador e um cache cujo tamanho depende do conteúdo. A base comprimida desse molde ocupou 3.194.671 bytes a 300 DPI e 430.214 bytes a 96 DPI, somando comprimentos dos blocos sem contar capacidade ociosa.

### Método

Todos os modos usam pipeline, qualidade 90 e 4:4:4 com reinícios a cada 128 linhas. Cada processo foi medido isoladamente com /usr/bin/time -v, incluindo leitura da arte, duas prévias, verificação por arquivo e persistência. CPU soma usuário e sistema. O RSS após o primeiro JPEG é uma amostra anterior à comparação com o arquivo de referência. Os picos incluem todas as etapas. Os arquivos ficam em `../grade-benchmarks/stream`. O modo convencional com --strips evita decodificação quando os bytes coincidem. O novo modo exige igualdade binária em cada unidade. O verificador externo também compara com os JPEGs sem segmentação.

### Lote de 500 pares únicos a 96 DPI

| Modo | Total | CPU | Pico RSS | RSS após primeiro JPEG |
|---|---:|---:|---:|---:|
| Nativo com --strips | 20,98 s | 24,35 s | 314,9 MiB | 191,9 MiB |
| --stream 2 | 20,14 s | 20,71 s | 220,1 MiB | 120,7 MiB |

Uma rodada por modo com grupos de oito. As onze amostras internas do novo modo registraram 123.560 KiB desde a primeira até a última unidade. Não há evidência de crescimento nesse intervalo. O ensaio anterior de 27,11 s incluía seis renderizações completas de controle. Aqui a verificação de cada ID usa arquivos já produzidos e validados, sem essas renderizações extras.

### Lote de três unidades a 300 DPI

| Configuração | Total | CPU | Pico RSS | RSS após primeiro JPEG |
|---|---:|---:|---:|---:|
| Nativo com --strips | 14,92 s | 46,83 s | 2.545,6 MiB | 731,0 MiB |
| --serial-bands com --strips | 27,76 s | 28,60 s | 855,9 MiB | 646,0 MiB |
| --stream 1 | 27,57 s | 28,42 s | 711,3 MiB | 136,5 MiB |
| --stream 2 | 15,87 s | 29,93 s | 1.242,8 MiB | 164,5 MiB |
| --stream 4 | 13,57 s | 44,65 s | 2.284,4 MiB | 218,7 MiB |

Medianas por coluna de três processos para nativo (15,63 / 14,92 / 14,82 s) e duas faixas (15,87 / 15,45 / 15,91 s). Os demais modos foram medidos uma vez. O primeiro nativo teve 1,38 s de persistência contra 0,22 e 0,18 s nas repetições, com parte do tempo sobreposta à geração. Usar duas faixas reduziu o pico em 51,2% e a CPU acumulada em 36,1% com 6,4% a mais no tempo mediano. Quatro faixas deram o menor tempo observado. Uma faixa deu o menor pico. A base representa a maior parte do tempo desse lote muito curto.

O modo requer referências validadas e mantém a reserva de RAM conservadora. O exemplo continua limitado ao molde com dois textos sólidos sem efeitos, sem lentes ou desfoque que exijam margens maiores. Validar com outras artes, inclusive fundos fotográficos pouco compressíveis, mais repetições e lotes grandes a 300 DPI antes de calibrar a escolha automática. A quantidade de faixas nativas varia com o paralelismo disponível. Os resultados não determinam uma exigência mínima de RAM da máquina.

### Reprodução

Usar o mesmo CDR, CSV3, CSV500 e as referências da seção anterior. A pasta STREAM deve estar vazia. No ensaio anterior os diretórios slimjpg e strips ficam em PIPE e ref300 e lote ficam em SERIE.

```sh
cargo build --offline --locked --release --example cdr_batch --features lab-turbo
exe=target/release/examples/cdr_batch
measure_stream() {
    tag=$1
    dpi=$2
    csv=$3
    ref=$4
    shift 4
    /usr/bin/time -v "$exe" "$CDR" "$csv" "$STREAM/$tag" auto pipeline 8 --dpi "$dpi" "$ref" "$@" >"$STREAM/$tag.json" 2>"$STREAM/$tag.log" || return 1
    "$exe" recover "$STREAM/$tag"
}
measure_stream native 300 "$CSV3" "$PIPE/slimjpg" --strips
measure_stream serial 300 "$CSV3" "$PIPE/slimjpg" --strips --serial-bands
for n in 2 1 4; do measure_stream "stream$n" 300 "$CSV3" "$PIPE/slimjpg" --stream "$n"; done
measure_stream lote2 96 "$CSV500" "$PIPE/strips" --stream 2
measure_stream loteNative 96 "$CSV500" "$PIPE/strips" --strips
measure_stream 2b 300 "$CSV3" "$PIPE/slimjpg" --stream 2
measure_stream nb 300 "$CSV3" "$PIPE/slimjpg" --strips
measure_stream nc 300 "$CSV3" "$PIPE/slimjpg" --strips
measure_stream 2c 300 "$CSV3" "$PIPE/slimjpg" --stream 2
python3 scripts/check_jpeg_strips.py "$SERIE/ref300" "$STREAM/2c"
python3 scripts/check_jpeg_strips.py "$SERIE/lote" "$STREAM/lote2"
sh scripts/verify.sh
cargo clippy --offline --locked -p grade-connector-tracedraw --all-targets --features lab-turbo -- -D warnings
cargo test --offline --release --locked --features lab-turbo --example cdr_batch
```

Os 11 diretórios passaram em recover. Os 1.027 JPEGs produzidos nas repetições coincidiram byte a byte com suas respectivas referências segmentadas. O Pillow conferiu ainda todos os pixels RGB, dimensões, densidade, amostragem 4:4:4 e quantização das 503 imagens do modo de duas faixas contra os lotes sem segmentação. O SHA-256 do CDR original e da cópia coincidiu.

A primeira chamada com --stream foi rejeitada pelo binário anterior. O teste sintético cobre três alturas, atualização na borda das linhas 127 e 128, última faixa parcial e unidade repetida. Na menor altura foi necessário posicionar a mudança dentro da imagem para que o teste exercitasse uma alteração real. Passaram 60 testes do workspace, sete do exemplo, Clippy e cargo deny. Persistem os avisos sobre dependências duplicadas e turbojpeg restrito aos exemplos. Pendentes CI e revisão humana. Para voltar ao caminho anterior, substituir --stream N por --strips no laboratório.

## ENG-004 — 500 peças a 300 DPI e fidelidade de cor RGB

Investigação local de 14 de dezembro de 2026 no mesmo Linux de quatro CPUs disponíveis. A arte, as planilhas, os perfis e as saídas permanecem em diretórios externos ao Git. A pasta de resultados é `../grade-benchmarks/print300`. O painel é o das costas da camiseta, com substituições de nome e número. Os resultados de desempenho usam o codificador rápido anterior. A avaliação de cor isola outras configurações em três personalizações.

### Desempenho

Uma execução por modo com a mesma planilha de 500 pares únicos agrupados, 7.113 × 9.629 pixels, qualidade 90, 4:4:4, pipeline, grupos de uma unidade, JPEG por faixas de 128 linhas e cache da base em DEFLATE no modo contínuo. Medição externa com /usr/bin/time -v, CPU de usuário mais sistema. Um e dois renderizadores foram medidos separadamente, sem compilações durante essas rodadas. Não foi ensaiado o modo de quatro faixas em lote longo.

O controle usa o caminho anterior com --sampled --strips. Confronta o RGBA das linhas 1, 100, 200, 300, 400 e 500 com a renderização integral. Essas conferências duraram 72,10 s. Houve desenvolvimento e compilação durante a geração do controle. Ele serve como referência de conteúdo e não como linha de base de desempenho. Os modos contínuos leem os 500 JPEGs de controle e recusam qualquer byte diferente antes do envio ao gravador. O tempo total inclui essa leitura.

| Lote de 500 a 300 DPI | Total | CPU | Pico RSS | RSS após 1.º JPEG | RSS em id=500 | Renderização | Codificação | Persistência |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Controle (`--sampled --strips`) | 4 min 15,94 s | 468,81 s | 3.130,7 MiB | 758,5 MiB | 792,6 MiB | 72,29 s | 93,49 s | 62,33 s |
| `--stream 2` | 2 min 37,70 s | 174,16 s | 1.241,6 MiB | 163,3 MiB | 39,9 MiB | 70,26 s | 63,51 s | 63,77 s |
| `--stream 1` | 2 min 40,61 s | 167,72 s | 710,7 MiB | 135,5 MiB | 139,1 MiB | 78,50 s | 62,64 s | 57,26 s |

Em todas as três séries, os 500 JPEGs ocuparam 1.440.643.113 bytes (1,342 GiB), com 24.156 reaproveitamentos e 13.844 codificações de faixas (502 edições de campos e 1.003 faixas compostas). A base DEFLATE ocupou 3.194.671 bytes nos modos contínuos. A conferência externa confirmou zero bytes divergentes entre controle, `--stream 2` e `--stream 1` nos 500 arquivos. No modo de uma faixa, o RSS após o primeiro JPEG estabilizou entre 139,0 e 139,1 MiB de id=50 até id=500 (142.476 KiB fixos de id=350 a id=500, sem swaps). No modo de duas faixas, ficou em 168,2–168,3 MiB até id=400 e recuou para 39,8–39,9 MiB em id=450–500 (612 falhas maiores de página e zero swaps, compatível com recuperação de páginas limpas pelo kernel). Não houve evidência de crescimento de memória ao longo das 500 peças.

No lote longo, `--stream 1` acrescentou apenas 2,91 s (1,8%) ante `--stream 2`, gastou 6,44 s menos CPU e reduziu o pico de RAM em 530,9 MiB (42,8%). Como a base é gerada uma vez e reaproveitada 500 vezes, uma faixa passa a ser a opção preferencial para lotes longos a 300 DPI. Em lotes curtos, duas faixas ainda economizam cerca de 12 s no preparo inicial da base.

### O que significa equivalência de cor

O color/color.xml do CDR informa modelo RGB, objetos RGB, CMYK e cinza, sRGB IEC61966-2.1, U.S. Web Coated (SWOP) v2, Dot Gain 20% e intenção colorimétrica relativa. O perfil CMYK do desenho é de entrada. O ensaio não o atribui à impressora. O perfil RGB ficou fora do repositório, com identificação por SHA-256 no gerador de provas.

Na revisão TraceDraw 03e60a9, consultar em apps/tracedraw/src os arquivos settings.rs (ColorPrefs), app.rs (apply_color_settings e gray_dot_gain), ui/dialogs.rs (ExportState) e export.rs (page_file, encode_raster_with e record_dpi). Em crates/render/src/lib.rs, page_image_in ativa o papel antes de desenhar e compõe o resultado sobre branco. A exportação JPEG RGB usa image 0.25.10, qualidade inicial 90 e densidade JFIF, sem atribuir um ICC RGB. A política padrão da aplicação usa sRGB, escolhe o CMYK do desenho se disponível, ativa compensação do ponto preto e deixa a aplicação de ganho de ponto cinza desativada. Uma instalação com configurações personalizadas pode divergir.

O modo --tracedraw-rgb reproduz essas escolhas no painel automático do laboratório. A opção --no-bpc antes desse modo desliga só a compensação do ponto preto. O caminho anterior do worker continua inalterado. A opção --proof-rgb gera em um processo separado o JPEG RGB integral mais três diagnósticos por unidade, fora do diário de recuperação. São o PNG RGBA opaco sem perdas, o JPEG TurboJPEG e o JPEG image com reinícios, todos provenientes do mesmo raster. O modo --paper permite testar somente a composição com papel no caminho TurboJPEG. Nenhum ensaio executou a interface gráfica do TraceDraw, o CorelDRAW ou um RIP de produção.

| Três peças a 300 DPI (cor RGB) | Total | CPU | Pico RSS | Renderização | Codificação |
|---|---:|---:|---:|---:|---:|
| `bpc` (`--proof-rgb`, integral + diagnósticos, BPC ligada) | 50,07 s | 141,54 s | 2.586,8 MiB | 35,32 s | 14,00 s |
| `bpc2` (`--tracedraw-rgb --stream 2`, BPC ligada) | 17,66 s | 30,86 s | 1.245,9 MiB | 13,47 s | 3,51 s |
| `bpc1` (`--tracedraw-rgb --stream 1`, BPC ligada) | 30,17 s | 30,70 s | 712,2 MiB | 25,47 s | 3,72 s |
| `rgb2` (`--tracedraw-rgb --stream 2`, BPC desligada) | 19,68 s | 32,57 s | 1.246,1 MiB | 14,43 s | 3,82 s |
| `rgb1` (`--tracedraw-rgb --stream 1`, BPC desligada) | 29,45 s | 30,29 s | 711,2 MiB | 25,09 s | 3,66 s |

As rodadas `rgb`, `rgb1` e `rgb2` (com BPC desligada) foram geradas antes da introdução da opção `--no-bpc`, reproduzindo o mesmo estado da preparação (`bpc=false`). Em `bpc`, `bpc1` e `bpc2`, a saída confirmou `cmyk_to_srgb_bpc=true`, `paper=true`, `desktop_rgb=true`, `cmyk_icc=true` e `bpc=true`. A base DEFLATE com BPC ligada ocupou 3.194.533 bytes. O codificador `image` 0.25.10 consumiu 3,51–3,72 s para 150 faixas (~24 ms/faixa), frente a ~4,5 ms/faixa do TurboJPEG no lote longo (~5,3 vezes mais rápido na codificação).

A comparação compare-rgb lê os valores de canais com a mesma decodificação TurboJPEG para os dois JPEGs. Para PNG usa tiny-skia. Mede diferença absoluta por canal e ΔE00 digital sobre todos os pixels, interpretando ambos os arquivos em sRGB pelo Color::delta_e2000 do TraceDraw. O corte de 2 é descritivo e não define tolerância de impressão. Não há conversão da impressora nessa medida. Os testes de equivalência verificam também dimensões, amostragem, tabelas de quantização, DPI e marcadores APP2 e APP14. Um teste negativo detectou e corrigiu a aceitação de um novo perfil ICC em uma imagem com os mesmos pixels.

| Comparação em 300 DPI (3 peças, 68.491.077 pixels cada) | Pixels diferentes | Pixels com ΔE00 > 2 | ΔE00 médio | ΔE00 máximo | Máx. RGB (R, G, B) |
|---|---:|---:|---:|---:|---|
| Papel (`ref300` vs. `rgb/diagnostics/turbo`) | 0 | 0 | 0,0000 | 0,00 | 0, 0, 0 |
| BPC (`rgb` sem BPC vs. `bpc` com BPC, mesmo `image`) | 753.331 | 614.757 | 0,0640 | 15,85 | 40, 42, 43 |
| Codificador (`bpc` `image` vs. `bpc/diagnostics/turbo`, mesmo raster) | 716.058–796.502 | 22.480–23.505 | 0,0060–0,0066 | 13,38 | 14, 12, 17 |
| Combinado (`ref300` antigo vs. `bpc` TraceDraw RGB) | 1.293.322–1.373.766 | 620.161–621.186 | 0,0679–0,0685 | 15,66 | 38, 39, 42 |
| Perda JPEG `image` (`bpc/diagnostics/*.png` vs. `bpc/*.jpg`) | 61.598.353–61.722.548 | 258.274–270.639 | 0,1477–0,1593 | 23,90–26,94 | 44, 34, 45 |
| Perda JPEG TurboJPEG (`bpc/diagnostics/*.png` vs. `bpc/diagnostics/turbo/*.jpg`) | 61.598.749–61.723.050 | 258.807–267.719 | 0,1477–0,1593 | 25,00–27,04 | 43, 33, 45 |
| Faixas contínuas (`bpc` integral vs. `bpc2` e `bpc1`) | 0 | 0 | 0,0000 | 0,00 | 0, 0, 0 |

Os resultados isolam a origem da diferença de cor nesta arte. O papel antes dos modos de mesclagem não alterou nenhum pixel neste arquivo, embora deva ser mantido para artes com mesclagem. A compensação do ponto preto é o fator dominante: sem BPC, a conversão CMYK→sRGB clareia sombras de forma sistemática (na peça `0001`, diferença média com sinal `[-0,17888, -0,19654, -0,19475]` frente a MAE `[0,18226, 0,19959, 0,19774]`, com 614.757 pixels acima de ΔE00 2 e desvio máximo de 15,85). Já a troca entre `image` 0.25.10 e TurboJPEG 3.1.0 sobre o mesmo raster (com papel e BPC ligados) preserva exatamente as tabelas de quantização IJG Q90 4:4:4, apresenta viés médio com sinal próximo de zero (`[-0,00015, -0,00022, +0,00018]`) e mantém a mesma distância média frente ao PNG sem perdas (`ΔE00 médio 0,1477–0,1593`). A segmentação por faixas contínuas (`bpc1` e `bpc2`) reproduziu exatamente os 68.491.077 pixels da exportação integral `bpc`.

### Como reproduzir

Usar CDR, CSV3, CSV500 da seção anterior e uma nova pasta OUT, com espaço para os três lotes de 500 e os diagnósticos. Para cronometrar, usar /usr/bin/time -v antes do executável nas três primeiras chamadas de geração. Executar a comparação de cor depois, fora do cronômetro.

```sh
cargo build --offline --locked --release --example cdr_batch --features lab-turbo
exe=target/release/examples/cdr_batch
"$exe" "$CDR" "$CSV500" "$OUT/control" auto pipeline 8 --dpi 300 --sampled --strips
for n in 2 1; do
    "$exe" "$CDR" "$CSV500" "$OUT/s$n" auto pipeline 8 --dpi 300 "$OUT/control" --stream "$n"
done
"$exe" "$CDR" "$CSV3" "$OUT/rgb" auto pipeline 8 --no-bpc --proof-rgb --dpi 300
"$exe" "$CDR" "$CSV3" "$OUT/bpc" auto pipeline 8 --proof-rgb --dpi 300
for n in 2 1; do
    "$exe" "$CDR" "$CSV3" "$OUT/bpc$n" auto pipeline 8 --tracedraw-rgb --dpi 300 "$OUT/bpc/diagnostics/segmented" --stream "$n"
    python3 -B scripts/check_jpeg_strips.py "$OUT/bpc" "$OUT/bpc$n"
done
for job in control s2 s1 rgb bpc bpc2 bpc1; do "$exe" recover "$OUT/$job"; done
for id in 0001 0002 0003; do
    "$exe" compare-rgb "$SERIE/ref300/$id.jpg" "$OUT/rgb/diagnostics/turbo/$id.jpg"
    "$exe" compare-rgb "$OUT/rgb/$id.jpg" "$OUT/bpc/$id.jpg"
    "$exe" compare-rgb "$OUT/bpc/$id.jpg" "$OUT/bpc/diagnostics/turbo/$id.jpg"
    "$exe" compare-rgb "$SERIE/ref300/$id.jpg" "$OUT/bpc/$id.jpg"
    "$exe" compare-rgb "$OUT/bpc/diagnostics/$id.png" "$OUT/bpc/$id.jpg"
    "$exe" compare-rgb "$OUT/bpc/diagnostics/$id.png" "$OUT/bpc/diagnostics/turbo/$id.jpg"
    "$exe" compare-rgb "$OUT/bpc/$id.jpg" "$OUT/bpc2/$id.jpg"
done
python3 -B scripts/print_proof.py "$CDR" "$OUT/provas" "$OUT/bpc/0001.jpg" "$OUT/bpc2/0001.jpg" "$OUT/s2/0001.jpg"
python3 -B scripts/test_print_proof.py
sh scripts/verify.sh
cargo clippy --offline --locked -p grade-connector-tracedraw --all-targets --features lab-turbo -- -D warnings
cargo test --offline --release --locked --features lab-turbo --example cdr_batch
```

O gerador de provas exige o perfil sRGB previamente conferido desse CDR. Ele cria cópias em diretório novo. O marcador APP2 vem depois de APP0 e não altera as tabelas nem os dados comprimidos. O perfil é atribuído aos valores que já estão em sRGB. Não há conversão para o perfil de saída do dispositivo. O [guia do RasterLink7, página 62](https://mimaki.com/archives/034/202412/D203522-28_RasterLink7_ReferenceGuide_e.pdf#page=62) descreve a escolha do perfil de entrada e a preferência pelo perfil incorporado. Registrar essa opção no RIP real durante a homologação, junto com a mídia, tinta, perfil de saída, modo de impressão e eventual transferência térmica.

Os três pares de prova gerados em `../grade-benchmarks/print300/provas` a partir de `0001` (`CAIO;7`) são: `01` (`bpc/0001.jpg`, TraceDraw RGB integral com papel e BPC, 2.752.473 / 2.755.635 bytes), `02` (`bpc2/0001.jpg`, TraceDraw RGB contínuo em 2 faixas com reinícios RST0–RST7, 2.752.949 / 2.756.111 bytes) e `03` (`s2/0001.jpg`, caminho rápido anterior sem BPC em TurboJPEG, 2.771.723 / 2.774.885 bytes). Em cada par, a versão `-sRGB-ICC.jpg` difere apenas pela inserção de 3.162 bytes do segmento APP2; os seis hashes foram conferidos contra `proof-hashes.txt`.

Todos os diretórios de ensaio (`control`, `s2`, `s1`, `rgb`, `rgb1`, `rgb2`, `bpc`, `bpc2` e `bpc1`) passaram em `recover`. `check_jpeg_strips.py` confirmou igualdade em pixels RGB, dimensões, densidade, marcadores APP2/APP14 e quantização para `bpc` vs. `bpc2`, `bpc` vs. `bpc1`, `rgb` vs. `rgb2` e `rgb` vs. `rgb1`. A opção inválida `--no-bpc --paper` foi rejeitada antes de criar o diretório de saída. Os dados digitais completos constam em `../grade-benchmarks/print300/digital.json` e o SHA-256 do CDR permaneceu íntegro (`e335b3de...26de5c`).

Passaram os cinco gates de `sh scripts/verify.sh` (60 testes do workspace, `cargo deny --offline check` com `advisories ok, bans ok, licenses ok, sources ok`), os três testes de `scripts/test_print_proof.py`, `cargo clippy --features lab-turbo` e os nove testes do exemplo `cdr_batch`. Persistem os avisos sobre versões duplicadas e `turbojpeg` usado apenas em exemplos. Pendentes homologação real em RIP/impressora (incluindo decisão sobre ICC incorporado e avaliação de TurboJPEG com `paper=true` + `bpc=true`), ensaio com artes de fundo fotográfico pouco compressível, CI remota e revisão humana. Para manter o comportamento anterior do conector, nenhum ajuste de BPC ou papel foi ativado no caminho padrão do worker.

## ENG-004 — Fundo fotográfico, base adaptativa RGB e seleção automática de paralelismo

Investigação local de 14 de dezembro de 2026 no mesmo Linux de 4 CPUs e 8 GB de RAM (`../grade-benchmarks/photo300`, fora do Git). O laboratório `cdr_batch` ganhou leitura de `.tdraw`, gerador determinístico de fixtures fotográficas sintéticas (`make-photo-fixture`) com a mesma geometria do painel real (`602,18 × 815,25 mm` → `7.113 × 9.629 px` a 300 DPI), armazenamento adaptativo de base por faixa (`BandBase`: `DeflateRgb` quando reduz ao menos 12,5% sobre RGB opaco, senão `RawRgb` limitado estritamente a 3 bytes/px), liberação de `tracedraw_render::clear_kept_memory()` após o preparo da base em `id=1`, e seleção automática de paralelismo (`--stream auto`) em `examples/support/plan.rs`.

### Baseline vs. base adaptativa (`BandBase` RGB + limpeza de cache)

Duas fixtures sintéticas foram geradas para isolar o efeito de baixa compressibilidade DEFLATE: `photo150.tdraw` (bitmap embutido 150 DPI `3.557 × 4.815 px`, grão realista, `.tdraw` de 40,8 MB, JPEG Q90 4:4:4 de 20 MiB) e `stress300.tdraw` (pior caso nativo 300 DPI `7.113 × 9.629 px`, grão forte, `.tdraw` de 193,5 MB, JPEG de 55 MiB). Todas as rodadas `--stream` compararam 100% dos JPEGs byte a byte com suas referências (`--sampled --strips`), com zero swaps.

| Ensaio a 300 DPI (7.113 × 9.629) | Base (`Deflate/Raw`) | Tempo total | CPU | Pico RSS | RSS após 1.º JPEG | Tempo `render` |
|---|---:|---:|---:|---:|---:|---:|
| `photo150` 3 peças — baseline DEFLATE RGBA (`--stream 1`) | 261,3 MiB (RGBA) | 11,02 s | 10,97 s | 610,0 MiB | 492,6 MiB | 7,24 s |
| `photo150` 3 peças — otimizado `BandBase` (`--stream 1`) | 197,9 MiB (`0/4`) | 8,87 s | 9,08 s | 503,5 MiB | 341,8 MiB | 5,25 s |
| `photo150` 3 peças — otimizado `BandBase` (`--stream 2`) | 197,9 MiB (`0/4`) | 8,75 s | 9,26 s | 511,2 MiB | 341,8 MiB | 4,70 s |
| `photo150` 3 peças — otimizado `BandBase` (`--stream 4`) | 197,9 MiB (`0/4`) | 8,38 s | 9,60 s | 518,0 MiB | 340,1 MiB | 4,39 s |
| `photo150` 50 peças — baseline DEFLATE RGBA (`--stream 1`) | 261,3 MiB (RGBA) | 44,15 s | 40,23 s | 599,1 MiB | 490,6 MiB (`id=50`: 532,7) | 17,90 s |
| `photo150` 50 peças — otimizado `BandBase` (`--stream 1`) | 197,9 MiB (`0/4`) | 42,31 s | 30,56 s | 503,9 MiB | 342,2 MiB (`id=50`: 402,6) | 8,09 s |
| `stress300` 3 peças — baseline DEFLATE RGBA (`--stream 1`) | 273,4 MiB (expandiu) | 18,23 s | 17,59 s | 1.276,9 MiB | 1.125,3 MiB | 7,20 s |
| `stress300` 3 peças — otimizado `BandBase` (`--stream 1`) | 197,9 MiB (`0/4`) | 18,64 s | 15,61 s | 1.118,5 MiB | 702,6 MiB | 5,10 s |
| `stress300` 3 peças — otimizado `BandBase` (`--stream 2`) | 197,9 MiB (`0/4`) | 17,28 s | 15,59 s | 1.120,0 MiB | 703,9 MiB | 4,50 s |
| `stress300` 3 peças — otimizado `BandBase` (`--stream 4`) | 197,9 MiB (`0/4`) | 15,57 s | 16,34 s | 1.117,7 MiB | 701,8 MiB | 4,37 s |
| `master.cdr` 3 peças — otimizado `BandBase` (`--stream 1`) | 2,24 MiB (`4/0`) | 26,70 s | 27,08 s | 711,0 MiB | 114,8 MiB | 24,91 s |
| `master.cdr` 3 peças — otimizado `BandBase` (`--stream 2`) | 2,24 MiB (`4/0`) | 14,71 s | 27,50 s | 1.242,6 MiB | 143,2 MiB | 13,34 s |

Sem a adaptação, o DEFLATE sobre RGBA expandiu a base do `stress300` para `286.643.687 bytes` (273,4 MiB, +9,5 MiB além dos 263,9 MiB de RGBA cru) e elevou o `render` de 50 peças em `photo150` para 17,90 s. Com `BandBase` (`DeflateRgb` com `BoundedWriter` em 87,5% do RGB e fallback `RawRgb` a 3 B/px) e `clear_kept_memory()`, a base fotográfica ficou travada em `207.521.775 bytes` (197,9 MiB), o `render` de 50 peças caiu 54,8% (17,90 s → 8,09 s, -24,0% de CPU), o RSS após o 1.º JPEG em `stress300` caiu 422,7 MiB (1.125,3 → 702,6 MiB), e até o `master.cdr` vetorial melhorou (base de 3,05 → 2,24 MiB e RSS pós-1.º JPEG de 136,5 → 114,8 MiB em 1 faixa).

### Seleção automática de paralelismo (`--stream auto`)

O planejador em `examples/support/plan.rs` combina dimensões/resolução, núcleos disponíveis, RAM livre (`MemAvailable` e pressão `Economy`), tamanho do lote (`units`) e inspeção de cobertura raster restrita ao painel selecionado (`inspect_art_memory`). O estimador de pico é calibrado para o pior caso híbrido (composição vetorial/FX de ~8× a faixa RGBA por worker + reserva proporcional da base RGB + `bitmap_mib` decodificado + cache JPEG).

| Cenário `--stream auto` (300 DPI) | Cobertura / Bitmap no painel | Decisão (`reason`) | Pico estimado | Pico RSS real |
|---|---|---|---:|---:|
| `master.cdr`, 3 peças (~6 GiB livres) | `14%` / `3 MiB` | `2 faixas` (`balanced_short_high_res`) | 1.325 MiB | 1.243,0 MiB |
| `master.cdr`, 3 peças (`GRADE_LAB_AVAILABLE_MIB=2400`) | `14%` / `3 MiB` | `2 faixas` (`balanced_short_high_res`) | 1.325 MiB | 1.245,1 MiB |
| `photo150.tdraw`, 50 peças (~6 GiB livres) | `100%` / `66 MiB` | `1 faixa` (`long_high_res_batch`) | 1.029 MiB | 503,3 MiB |
| `stress300.tdraw`, 3 peças (~6 GiB livres) | `100%` / `262 MiB` | `2 faixas` (`balanced_short_high_res`) | 1.761 MiB | 1.118,2 MiB |
| `stress300.tdraw`, 3 peças (`GRADE_LAB_AVAILABLE_MIB=2400`) | `100%` / `262 MiB` | `1 faixa` (`memory_capped`) | 1.225 MiB | 1.117,4 MiB |
| `stress300.tdraw`, 3 peças (`GRADE_LAB_AVAILABLE_MIB=1200`) | `100%` / `262 MiB` | Recusado antes de criar pasta | 1.225 MiB > 900 MiB | — |

### Como reproduzir e verificações

```sh
cargo build --offline --locked --release --example cdr_batch --features lab-turbo
exe=target/release/examples/cdr_batch
"$exe" make-photo-fixture "$OUT/photo150.tdraw" photo
"$exe" make-photo-fixture "$OUT/stress300.tdraw" stress
"$exe" "$OUT/photo150.tdraw" "$CSV3" "$OUT/p150_ref" auto pipeline 8 --dpi 300 --sampled --strips
"$exe" "$OUT/photo150.tdraw" "$OUT/amostra50.csv" "$OUT/auto_p150_50" auto pipeline 8 --dpi 300 "$OUT/p150_50_ref" --stream auto
GRADE_LAB_AVAILABLE_MIB=2400 "$exe" "$OUT/stress300.tdraw" "$CSV3" "$OUT/auto_s300_tight_v2" auto pipeline 8 --dpi 300 "$OUT/s300_ref" --stream auto
GRADE_LAB_AVAILABLE_MIB=2400 "$exe" "$CDR" "$CSV3" "$OUT/auto_vec3_tight_v2" auto pipeline 8 --dpi 300 "$SERIE_SLIM" --stream auto
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline --locked
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
cargo test --workspace --offline --locked
cargo deny --offline check
cargo clippy --offline --locked -p grade-connector-tracedraw --all-targets --features lab-turbo -- -D warnings
cargo test --offline --release --locked --features lab-turbo --example cdr_batch
```

Todos os 27 diretórios de ensaio em `../grade-benchmarks/photo300` passaram em `recover`. `scripts/check_jpeg_strips.py` confirmou igualdade em RGB, dimensões, densidade, marcadores `APP2`/`APP14` e quantização para `photo150`, `stress300` e `master.cdr`; o SHA-256 de `master.cdr` permaneceu íntegro (`e335b3de...26de5c`). Passaram `fmt`, `check`, `clippy -D warnings`, 60/60 testes do workspace, `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`), `clippy --features lab-turbo` e 17/17 testes do exemplo `cdr_batch` (incluindo os 6 novos testes unitários do planejador, o teste de `BandBase` e o round-trip da fixture fotográfica). O caminho padrão do worker de produção (`src/engine.rs`) e `grade-core` permaneceram inalterados. Pendentes homologação real em RIP/impressora, validação com um CDR fotográfico real de cliente (incluindo arte híbrida foto + efeitos vetoriais), CI remota e revisão humana.

## Consolidação de ENG-001, ENG-003 e ENG-004 em 15 de dezembro de 2026

O responsável revisou e aprovou o PR #16 em `2389b72`. A sequência preserva o histórico de #15 (`354077c` conciliado em `3870f41`), #13 (`396c96e` conciliado em `fc4e26b`) e #14 (`f7cae32` conciliado com `fc4e26b`). No conflito de AGENTS.md foi adotada a orientação de tabelas compactas do #14. A lista de 14 módulos do núcleo corresponde à união das duas branches. Não houve alteração de contrato.

No Linux, sobre a árvore combinada de #14 antes do registro destas evidências, passaram os seguintes comandos.

- `sh scripts/verify.sh` — cinco gates, 141 testes, nenhum ignorado, avisos de versões duplicadas preservados.
- `cargo test --locked --examples --workspace` — 10 testes.
- `python3 -B -m unittest discover -s scripts -p 'test_*.py'` — 5 testes.
- `cargo build --locked --example tracedraw_lab_worker --example ipc_recovery --bin grade-connector-tracedraw` e `sh scripts/test_recovery.sh` — recuperação, colisão e bloqueio de operação protegida verificados.
- `cargo build --locked --release --example persistence` e `sh scripts/test_persistence.sh` — saída 0, incluindo recusas esperadas para conflitos e arquivos órfãos.

As execuções locais não cobrem homologação nativa, RIP real, revisão comercial ou liberação. Conferir revisão humana e CI dos PRs e dos respectivos merges no GitHub.

## ENG-004 — Pré-voo local

15/12/2026, Linux, branch `feat/eng-004-preflight`, diff local sobre `195fc29`. VAL-02, recálculo de VAL-03, LIS-02 e GEO-01–02. O relatório separa a demanda física da capacidade de executar a peça. Em duas linhas de quantidades 2 e 1 com frente e costas, são três unidades e seis peças mesmo quando falta a dimensão das costas GG. O erro identifica registro e peça até a correção. Sem configuração de peças o total físico fica incompleto. O cálculo reaproveita a validação da lista e a preparação de peça sem percorrer a lista novamente a cada peça.

- `cargo test --locked -p grade-core --test preflight` — falha inicial por API ausente. Dois defeitos reproduzidos durante o desenvolvimento foram corrigidos. Uma linha incompleta ocultava o estouro de valores conhecidos e uma quantidade inválida ocultava a falta de peças. Após as correções, sete testes passaram, incluindo a ordem das linhas, correção, localização e destinos de revisão.
- `sh scripts/verify.sh` — saída 0 nos cinco gates com 148 testes aprovados, nenhum ignorado e avisos de versões duplicadas preservados. Sem novas dependências. Registros documentais finalizados após a execução.
- A preparação detalhada aguarda a resolução das pendências da linha. Cada peça informa a primeira falha de preparação. O relatório é uma consulta local e não constitui aprovação. Avisos de texto, editor, perfil de saída e invalidação de aprovações persistentes ficam fora deste recorte. Revisão humana e CI remota pendentes.

O responsável deu parecer favorável ao diff do pré-voo local. O commit `0b5a0f5` passou nos cinco gates locais com 148 testes e na [CI do PR #17](https://github.com/leowonidascdr/grade/actions/runs/49600009948). A árvore integrada em `95621b6` é idêntica à revisada, com [CI pós-merge](https://github.com/leowonidascdr/grade/actions/runs/49601890477) aprovada nos dois sistemas.

## ENG-004 — Revisão local de texto

Linux, branch `feat/eng-004-text-review`, diff local sobre `95621b6`. ELE-03–04, VAL-02–03 e aceite H no núcleo. A consulta por plano de peça usa a política já escolhida para cada campo. O resultado distingue aviso de transbordamento, ajuste que requer prévia e falha impeditiva. O usuário pode indicar correção ou registrar aceite local da prévia. Cada nova medição começa sem decisão. A operação exclusiva de adaptação dispensa a consulta de texto.

- `cargo test --locked -p grade-core --test preflight` falhou inicialmente pela ausência de `TextReviewState` e `review_text`. Após implementação, `cargo test --locked -p grade-core --test preflight --test art` passou nos 14 testes. Exercitados dois registros, frente e costas, objetos distintos, correção, nova medição, fonte e objeto ausentes, transbordamento e métrica inválida.
- `sh scripts/verify.sh` passou nos cinco gates com 151 testes, nenhum ignorado e avisos de versões duplicadas preservados. Sem novas dependências. Registros documentais finalizados após a verificação.
- Os testes usam métricas sintéticas. A consulta registra uma decisão informada pelo chamador, sem comprovar renderização, persistir aprovação ou liberar produção. Nenhum limiar de proximidade da margem foi presumido. Na primeira verificação, D05, ensaio no editor, revisão humana e CI ainda estavam pendentes.

### D05 — Deliberação de 15/12/2026 e verificação do texto

O responsável aprovou as sete diretrizes registradas na revisão funcional 1.2. Na mesma branch, sobre `95621b6`, a primeira execução de `cargo test --locked -p grade-core --test preflight` falhou pela ausência de `reviewed_content`. Implementada a consulta, passaram os 16 testes de `cargo test --locked -p grade-core --test preflight --test art`. Conteúdo pendente, recusado ou bloqueado não é entregue pela consulta. A substituição explícita de fonte exige nova medição. O objeto vetorial não editável permanece bloqueado mesmo para campo vazio.

Com `cargo test --locked -p grade-connector-tracedraw --test phase2_equivalence phase2_text_personalization`, o worker de laboratório gravou texto vazio na cópia nativa. A reabertura confirmou o objeto editável sem conteúdo e o SHA-256 do mestre permaneceu igual. A consulta do núcleo e o comando do worker foram exercitados separadamente. A integração ponta a ponta da prévia e a homologação gráfica ainda não foram realizadas.

`sh scripts/verify.sh` passou nos cinco gates em Linux com 153 testes, zero falhas e zero ignorados. Avisos de versões duplicadas preservados. Sem alterações nos ODT, nas dependências ou no contrato IPC. A decisão de produto não substitui a revisão humana do diff.

O responsável aprovou o commit `7a421e6` do PR #18. No Ubuntu, o primeiro ensaio de isolamento do worker falhou sem reprodução em 100 execuções locais e 12 suítes do conector. A [repetição](https://github.com/leowonidascdr/grade/actions/runs/49624888457) passou sem alterar o teste. O merge `ebc7ec4` manteve a árvore revisada e passou nos [dois sistemas](https://github.com/leowonidascdr/grade/actions/runs/49628750600).

## ENG-004 — Prévia de personalização no TraceDraw

Em 15/12/2026, Linux, branch `feat/eng-004-render-preview`, diff sobre `ebc7ec4`. VAL-01, ELE-03–04, PLG-02 e D05. A biblioteca do conector liga a preparação da peça às operações existentes da sessão. O núcleo compartilha a extração de nome e número e a leitura das regras, sem depender de editor. Sem novas dependências ou alteração de IPC.

- `cargo test --locked -p grade-connector-tracedraw --test phase2_equivalence val01` falhou inicialmente pela ausência do adaptador. O teste também reproduziu a substituição do estado de trabalho pela prévia quando o plano usava a saída padrão. A correção reserva `piece-preview.tdraw` e `piece-preview.png` no diretório da sessão e devolve os bytes verificados. O teste passou após a correção.
- Ensaio sintético com o motor real do TraceDraw e autorização restrita ao worker de laboratório. Página de 200 × 120 mm a 96 DPI, PNG de 756 × 454 px. Conferência visual de JOÃO 07 e ANA 19. Comparação dos pixels de cada campo com JOÃO 19 e número vazio, repetição determinística, conferência de hashes do mestre e da cópia inicial. A variação Visitante acompanha o registro, sem inferir mudança de desenho.
- Recusas verificadas para resolução inválida e excessiva, objeto ausente, dimensão de página diferente, mestre divergente e capacidade indisponível no binário de produção. Para limitar memória, esta consulta experimental rejeita uma superfície RGBA estimada acima de 64 MiB sem reduzir a resolução. O limite é local à prévia e não constitui orçamento total do processo.
- `sh scripts/verify.sh` detectou o alerta de Clippy sobre `chunks_exact` no teste. Após usar `as_chunks`, os cinco gates passaram, com 154 testes, zero falhas e zero ignorados. Avisos de dependências duplicadas preservados. Registros finalizados após a verificação.
- Limites — Uma página nativa no tamanho da peça, personalização de textos de primeiro nível por UID, fonte e tamanho nominal compatíveis, posição e tipografia do mestre. O IPC não comprova todos os atributos de estilo. Ajuste automático necessário, posicionamento personalizado, adaptação e recorte ficam fora deste recorte. O PNG não aprova a unidade. Permanecem pendentes revisão humana, CI, interface e homologação gráfica.

O responsável aprovou a revisão do PR #19, integrado em `1732296`. Passaram as verificações [no PR](https://github.com/leowonidascdr/grade/actions/runs/49638305357) e [em main](https://github.com/leowonidascdr/grade/actions/runs/49640384799).

## ENG-004 — Prévia de cobertura e recorte

Em 15/12/2026, Linux, branch `feat/eng-004-coverage-preview` sobre `1732296`. VAL-01, COB-01–04 e ELE-01–02. O ensaio inicial de D03 adotou a seguinte convenção. Origem no canto inferior esquerdo do alvo, X para a direita e Y para cima, base externa da sangria inferior como referência e conversão pela calibração da página.

- A primeira execução falhou pela ausência da opção de adaptação. O teste de recorte também mostrou que o worker aceitava curva aberta. Após implementar a opção e recusar essa curva, passaram `cargo build --locked --example tracedraw_lab_worker` e `cargo test --locked -p grade-connector-tracedraw --test phase2_equivalence -- phase2_clip_to_mold val01_cover`.
- Motor TraceDraw com autorização simulada de laboratório. Página sintética de 700 × 940 mm a 25,4 DPI. Arte de 500 × 700 mm ampliada para 600 × 840 mm sobre molde de 580 × 840 mm. Amostras de pixels verificaram decote, laterais, faixas e brasão de 96 mm ou 80 mm com proteção. Sangrias esquerda, direita, superior e inferior de 6, 14, 18 e 10 mm resultaram em 620 × 868 mm. Conferidos o hash do mestre e as recusas por página insuficiente, molde ausente e objeto visível sem vínculo.
- `sh scripts/verify.sh` passou nos cinco gates com 155 testes, zero falhas e zero ignorados. Avisos de dependências duplicadas preservados. Os quatro PNGs foram capturados localmente em nova execução do teste com gravação temporária. Registros atualizados depois dos gates.
- Limites — Página única, transformações por objeto ou grupo de primeiro nível. A recusa de curvas abertas não certifica contornos complexos. Pendentes revisão humana, rotação, tolerâncias e CI remota. Sem autorização de produção ou integração.

### Aprovação visual de D03 em 15/12/2026

O responsável aprovou a [convenção de COB-02](../especificacoes/Grade_Especificacao_Funcional.txt) para alvos sem rotação após conferir a galeria local. O teste temporário `cargo test --locked -p grade-connector-tracedraw --test local_moldes local_cdr -- --nocapture` passou. O TraceDraw importou uma cópia do CDR sem avisos nem objetos ignorados. O ensaio isolou 40 curvas em páginas individuais preservando dimensões e aplicou a mesma arte sintética via `render_piece_with_options` a 25,4 DPI. A comparação byte a byte confirmou os 160 PNGs incorporados à galeria (SHA-256 do HTML `a87a46c7db3cf350ed7bf87f9ab50b979f3a3abbe47c7cad246247def319ee3e`). Dados externos mantidos fora do repositório.

O recorte ocultou o quadrado protegido em sete mangas e parte dele em outras três. O responsável confirmou que isso é esperado com essa arte de teste. Na produção, cada manga recebe arte de proporção próxima à sua. Não há ajuste automático motivado apenas pelo recorte. A sangria assimétrica foi conferida na vista integral. Rotação e tolerâncias finais continuam pendentes. A aprovação visual não substitui a revisão do diff ou a CI. Após a emenda 1.3, `sh scripts/verify.sh` passou com 155 testes, zero falhas e zero ignorados.

O responsável revisou e aprovou o diff de `20e9553`. O PR #20 foi integrado em `ef8ec01` com verificações aprovadas no [PR](https://github.com/leowonidascdr/grade/actions/runs/49647460517) e na [main](https://github.com/leowonidascdr/grade/actions/runs/49649199963).

## ENG-004 — Tolerâncias geométricas de D03

Em 15/12/2026, Linux, TraceDraw de laboratório, base `ef8ec01`. Ensaio solicitado pelo responsável para COB-01–04, ELE-01–02 e VAL-01, sem mudança do contrato do produto. O responsável adiou rotação e reservou a autorização comercial para o bloco de licenciamento.

### Método

- Reutilizar o ensaio de cobertura de `phase2_equivalence` com uma cópia local do CDR. Preservar transformações dos grupos na extração das 40 curvas fechadas. Isolar cada curva em página de 1100 × 960 mm, centro horizontal em 550 mm e base em 50 mm. Nenhum objeto ignorado pelo importador.
- Usar arte sintética de 500 × 700 mm com faixas e quadrado protegido de 80 × 80 mm centrado na arte. Para cada curva renderizar três recortes sem sangria e uma vista integral a 25,4 DPI com sangrias esquerda, direita, superior e inferior de 6, 14, 18 e 10 mm. A página a 96 DPI ocupa 4158 × 3629 pixels e cabe no limite de 64 MiB por superfície.
- Reabrir cada cópia nativa após conferir seu SHA-256 com a revisão retornada pelo conector. Aplicar as transformações ancestrais aos objetos. Comparar a caixa do molde, a arte e o quadrado com um cálculo independente. A escala é o maior dos quocientes entre largura expandida e 500 e entre altura expandida e 700. Com sangria, o centro horizontal passa a 554 mm e a base a 40 mm.
- Medir os quatro extremos visíveis da imagem pelos pixels cujo canal verde fica abaixo de 255 nesta paleta. Comparar com as bordas físicas projetadas usando as dimensões reais do PNG por eixo e Y invertido. A diferença é por borda, não por largura total. Para cobertura, comparar com a curva original preenchida de preto em renderização separada. Contar pixels brancos em regiões totalmente pretas da referência, excluindo as linhas atravessadas pela faixa branca intencional. Vazados originais e partes de elementos fora da máscara são esperados.

### Resultados e recomendação para revisão

| Vista | Casos | Maior diferença por borda | Equivalente aproximado |
|---|---:|---:|---:|
| Recorte a 25,4 DPI | 40 | 0,7301 px | 0,730 mm |
| Recorte a 50,8 DPI | 40 | 0,4601 px | 0,230 mm |
| Recorte a 96 DPI | 40 | 0,8666 px | 0,229 mm |
| Integral com sangria a 25,4 DPI | 40 | 0,7533 px | 0,753 mm |

Nos 160 documentos nativos, a maior diferença dimensional da caixa do molde foi inferior a 0,000001 mm. O quadrado manteve 80 × 80 mm. Os erros de posição do centro, alinhamento da base e limites da arte ficaram abaixo de 0,000001 mm. Nenhuma insuficiência de cobertura vetorial acima desse ruído numérico.

Manter como proposta para este escopo os limites absolutos de 0,01 mm nas dimensões do molde e do elemento protegido, 0,05 mm por eixo na posição e no alinhamento, 0,05 mm na referência de sangria e 1 pixel por borda da prévia. Exigir cobertura integral da área solicitada mesmo quando o desvio de posição estiver dentro do limite. Não usar o erro de rasterização para autorizar desvios vetoriais.

Os dados medem o percurso após a importação e a caixa envolvente dos contornos. Não comprovam fidelidade ponto a ponto ao CorelDRAW, posicionamento pela interface, equivalência entre editores, exportação ou precisão física da impressão. A sangria foi conferida na vista integral a uma resolução. A análise de branco não detecta erros de cor, defeitos na faixa excluída ou variações parciais de antialiasing.

### Execução e controles

- Ensaios temporários locais, sem incluir dados externos no Git. Executar `PART=i cargo test --locked -p grade-connector-tracedraw --test local_d03 local_cdr -- --nocapture` para cada partição de 0 a 3 por ID módulo 4 e `cargo test --locked -p grade-connector-tracedraw --test local_mask local_cdr -- --nocapture` para o controle sólido. Os cinco processos passaram. Comparação binária da cópia com o original aprovada.
- `python3 measure.py`, `python3 vector.py` e `python3 stats.py` confirmaram os 160 casos. Nenhum pixel branco inesperado nas regiões avaliadas dos 120 recortes comparados às respectivas máscaras. `python3 controls.py` detectou seis desvios simulados nos dados de medição, incluindo déficit de 0,001 mm, deslocamento de 0,051 mm e borda além de 1 px. Esses controles exercitam o método de análise. Não há bloqueio novo no produto.
- Após retirar os ensaios temporários da árvore, `sh scripts/verify.sh` passou nos cinco gates com 155 testes, zero falhas e zero ignorados. Avisos de dependências duplicadas preservados. Registros finalizados após a verificação. `git diff --check` passou. Relatório local com os 160 PNGs conferidos byte a byte.

### Integração do método de trabalho (PR #21) e implementação das tolerâncias homologadas (15/12/2026)

- **PR #21 (`AGENTS.md`, `cd9e1f2`):** aprovado pelo responsável, integrado em `main` em `5a9e51b` com CI verde no [PR](https://github.com/leowonidascdr/grade/actions/runs/49659784186) e [pós-merge em main](https://github.com/leowonidascdr/grade/actions/runs/49662089561) em Ubuntu 24.04 e Windows 2022. Branch `test/eng-004-d03-tolerancias` atualizada sobre `5a9e51b` preservando integralmente os registros locais.
- **Homologação e emenda 1.4:** em 15/12/2026, o responsável confirmou os limites de D03 (±0,01 mm dimensões vetoriais de molde, arte-base e elementos protegidos; ±0,05 mm por eixo em posicionamento, alinhamento e referência de sangria; nenhuma insuficiência real de cobertura permitida mesmo com posição dentro do limite; até 1 pixel por borda na prévia rasterizada sem flexibilizar o vetor). Registrados na revisão funcional 1.4 (`COB-02`, `ARE-02`, `ELE-02`, aceites `C–E`, `D03`) e no `MANIFESTO.md`.
- **TDD Red → Green no núcleo (`grade-core`):** suíte [tolerances.rs](../../crates/grade-core/tests/tolerances.rs) (7 testes cobrindo limites inclusivos positivos/negativos, eixos independentes, cobertura sem déficit com ruído IEEE 754 `1e-9 mm` escalado por `ulp`, sangria assimétrica, elemento protegido fora do contorno do molde, separação estrutural entre prévia rasterizada e geometria vetorial, contenção para peças brancas e entradas inválidas `NaN`/infinito/invertidas) falhou no Red (`E0432`) antes da implementação e passou **7/7** após implementar `D03_TOLERANCES`, `validate_vector_composition`, `validate_preview_edges` e `validate_preview_containment` em [geometry.rs](../../crates/grade-core/src/geometry.rs). Uma colisão de nome `Axis` com `grading::Axis` detectada pelo `cargo check --workspace --all-targets` foi resolvida renomeando o novo tipo para `CoordAxis`.
- **TDD Red → Green no conector (`grade-connector-tracedraw`):** suíte [d03_tolerances.rs](../../crates/grade-connector-tracedraw/tests/d03_tolerances.rs) (6 testes cobrindo TraceDraw real em `ClipToMold` a 25,4/50,8 DPI, `Full` com sangria assimétrica, manga com brasão protegido fora do contorno, peça branca por alfa e contenção, `Operation::Both` sem falso positivo em texto personalizado, bloqueio ponta a ponta em `render_piece_with_options` antes de `render_preview` com worker mock de desvio injetado, e regressões de UID de `ClipGroup` preexistente e grade de `76,2 mm` a `300 DPI`) falhou no Red (`E0432`/`E0599`/`E0609`) e passou **6/6** após implementar [coverage.rs](../../crates/grade-connector-tracedraw/src/coverage.rs), [lib.rs](../../crates/grade-connector-tracedraw/src/lib.rs) e a preservação do UID do molde em `ClipToMold` em [ops.rs](../../crates/grade-connector-tracedraw/src/ops.rs).
- **Revisão independente do diff:** revisão somente leitura com Claude Sonnet 5.5 identificou dois aprimoramentos aplicados e cobertos por testes de regressão: transferir o UID do molde diretamente em `ClipToMold` (`ops.rs`) preservando `inspect_shape` (`engine.rs`) para `ClipGroup`s preexistentes, e proteger a conferência de grade de pixels em `verified_pixels` (`lib.rs`) contra diferença de 1 ULP em medidas exatas em polegadas.
- **Repetição do ensaio nos 40 moldes reais (versão final):** cópia isolada do CDR verificada antes e depois pelo SHA-256 `40009ee5e7a3430992fc8c1a69656ff0ebcf3ff706e92ce2fc5ceb5e93b05f82`. Execução em `release` (`cargo test --locked --release -p grade-connector-tracedraw --test local_d03_verify -- --nocapture`, harness removido da árvore após a execução) aprovou **160/160 composições** pela validação oficial do produto (maiores desvios de borda rasterizada: recorte 25,4 DPI `0,7301 px`, 50,8 DPI `0,4601 px`, 96 DPI `0,8666 px`, integral com sangria 25,4 DPI `0,7533 px`) e bloqueou **6/6 controles negativos** (`+0,011 mm` molde, `+0,051 mm` arte, `+0,011 mm` brasão, `+0,051 mm` posição do brasão, `0,001 mm` déficit inferior de cobertura e `1,01 px` borda rasterizada).
- **Gates finais locais (versão final):** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` (**168 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados) e `git diff --check`. Zero novas dependências; `Cargo.toml`, `Cargo.lock`, `deny.toml`, `grade-connector-ipc` e `docs/referencias/` inalterados.
- **Limites e pendências:** rotação segue adiada; impressão física, equivalência entre outros editores e autorização comercial seguem fora deste recorte; a verificação de bordas rasterizadas por contraste completo permanece explícita para artes de contraste/máscara (evitando falso positivo em peças brancas sobre fundo branco), enquanto `render_piece_with_options` aplica automaticamente todas as validações vetoriais D03 e a coerência de grade/calibração da prévia. Pendentes revisão humana do diff integral, commit/PR e CI remota em Ubuntu e Windows.

O responsável revisou e aprovou o diff `5178048`. O PR #22 foi integrado em `17e9a27` com verificações aprovadas [no PR](https://github.com/leowonidascdr/grade/actions/runs/49760624040) e [em main](https://github.com/leowonidascdr/grade/actions/runs/49764018226), em Ubuntu 24.04 e Windows 2022. A árvore integrada é idêntica à revisada.

## ENG-004 — Fechamento das validações do Marco 3

Em 16/12/2026, Linux, branch `feat/eng-004-marco3-fechamento`, diff local sobre `17e9a27`. VAL-01–03, MOD-04, ARE-01–04, ELE-03–04, GEO-01, GEO-02 e GEO-04, aceites F, M e O. Sem novas dependências e sem alteração do contrato IPC.

- **Núcleo.** `approval` guarda aprovações por projeto, registro e peça. O estado renderizado fica capturado na prévia e uma prévia obsoleta é recusada na aprovação. Cada mudança invalida somente a peça e o registro afetados: registro, medidas do catálogo do tamanho, revisão do modelo, layout, áreas, regras, mestre e vínculos. Sobrescritas de outro tamanho não invalidam o tamanho aprovado. A decisão de texto é conferida contra a regra vigente (conteúdo, estilo, política de estouro e largura medida). Aprovação nunca afirma perfil de saída verificado nem autorização comercial.
- **Áreas.** Setas de 1 mm e 10 mm, conversão cm/mm, calibração por eixo com zoom e planejamento de composição que combina regras de elemento e objetos de áreas. Há recusa explícita de medida exata acima do espaço útil, do fundo anexado a uma área, de objeto em mais de uma área e da dupla transformação de objeto aninhado em grupo protegido. A edição absoluta de origem em área ancorada é recusada em vez de descartada.
- **Conector.** A prévia leva o estado renderizado, a calibração por eixo e as larguras reais medidas por objeto. A inspeção ignora camadas e objetos bloqueados e identificadores em branco. O preenchimento com recorte em área inteligente é recusado de forma explícita.

Procedimento. Primeiro os testes: `cargo test --locked -p grade-core --test approval_and_areas` e `cargo test --locked -p grade-connector-tracedraw --test marco3_validation` falharam pela ausência da API (`E0432`/`E0599`) antes da implementação. Após implementar passaram os 8 testes do núcleo e os 5 do conector. Os testes do conector usam arquivos nativos sintéticos com o motor real, 37 DPI (grade não unitária) e comparam as bordas do brasão nos tamanhos M e G com o limite de 1 pixel de D03.

Revisão independente somente leitura (revisor em contexto separado, 16/12/2026) apontou 11 achados, todos tratados. Os de maior efeito têm teste de regressão: aprovação de prévia obsoleta (crítico), aprovações compartilhadas entre projetos, invariantes de texto, regra de texto alterada depois da prévia, dupla transformação em grupos aninhados, bloqueio da unidade após invalidação por preflight, fundo anexado a área, edição de área ancorada, estouro de conversão e objetos bloqueados. Os de efeito menor foram corrigidos sem teste dedicado: ordenação estável de aprovações órfãs, origem ausente na calibração de `ClipToMold`, largura de parágrafo com estouro em `f64::MAX` e destino gradeado com `ClipToMold`. A cobertura de testes de regressão dos itens menores permanece como melhoria.

`sh scripts/verify.sh` passou nos cinco gates (formatação, compilação, Clippy com `-D warnings`, 181 testes, zero falhas e zero ignorados, e `cargo-deny` com `advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados). `git diff --check` passou. A árvore verificada é o diff local sobre `17e9a27`, ainda sem commit.

Limites e pendências. Aprovação em memória e por sessão (D01). Sem perfil de saída (SAI-01), autorização de produção (VAL-04), lotes ou fidelidade gráfica de D05. Recorte retangular de `Fill` e destinos gradeados com `ClipToMold` seguem sem ensaio no editor. Revisão humana do diff, commit, PR e CI remota pendentes.

O responsável revisou e aprovou o diff `3300b35` e autorizou o merge em 18/12/2026. O PR #23 foi integrado em `5bb3526` com verificações aprovadas [no PR](https://github.com/leowonidascdr/grade/actions/runs/49842082474) e [em main](https://github.com/leowonidascdr/grade/actions/runs/50261278172), em Ubuntu 24.04 e Windows 2022. A árvore integrada é idêntica à revisada.

## ENG-004 — Fidelidade gráfica de D05

Em 18/12/2026, Linux, branch `feat/eng-004-fidelidade-d05`, diff local sobre `5bb3526`. PLG-02, D05, VAL-01, VAL-03, aceite L e ADR-0002 v2. Sem novas dependências e sem alteração do contrato IPC `0.3.0-phase3`.

- **Núcleo (`grade-core::fidelity` e `approval`).** Modelo agnóstico de cores, perfis ICC, tintas spot/registro, transparências, modos de mesclagem e efeitos. A política padrão (`PreserveOriginal`) bloqueia conversão implícita de cor, descarte de perfil ICC, substituição de tinta spot/registro, achatamento/perda de transparência e incompatibilidades (`Lens`, `BlendIf`, `Overprint`, `OpacityMask`, `GroupIsolationOrKnockout`, `BlendMode`). Conversão explícita exige motivo não vazio e autorizações granulares sem permitir contornar perfil ICC corrompido nem efeito bitmap não preparado/obsoleto. `VisualTolerances` encapsula os limites (impedindo `NaN`/negativos/referência vazia) e `evaluate_cross_editor_equivalence` exige dois editores distintos, dimensões físicas e em pixels válidas e coerentes com `compared_pixels`, retornando sempre `Unverified(TolerancesNotApproved)` sob a política padrão `Unapproved` de D05 e `CapabilityUnavailable` quando faltar capacidade em um plugin (aceite L). `ApprovalBook::approve_piece_with_fidelity` recusa prévia bloqueada ou convertida e `approved_fidelity` retorna `None` após invalidação.
- **Conector e worker (`grade-connector-tracedraw`).** Em `engine.rs`, a preparação limpa `tracedraw_core::color::engine::clear()` quando `doc.cmyk_profile` está ausente ou inválido (eliminando o vazamento de perfil CMYK ICC entre documentos na mesma sessão), cruza `fonts.is_document_family` com `doc.fonts` do documento atual (evitando vazamento de fontes embutidas entre documentos) e emite aviso explícito para `raster_fx` não preparados/obsoletos (incluindo instâncias de símbolo). Em `ops.rs`, a exportação PDF usa `PdfStandard::X4` quando há perfil CMYK ICC válido, preservando cores originais, transparências vivas e embutindo `/OutputIntents /DestOutputProfile`; em `apply_plan`, preserva apenas `import_warnings` antes da preparação final para evitar duplicação. Em `fidelity.rs` e `lib.rs`, a inspeção cobre páginas, fundos, camadas, grupos, clip frames, símbolos, tabelas, traçados, preenchimentos, transparências, sombras, lentes, `BlendIf` e `raster_fx`; as capacidades reais da revisão `03e60a9` são declaradas por formato (`Pdf` sem lentes/`BlendIf`; `Cdr` ICC apenas em `v16+`, `preserves_spot: false` e blend modes só em `v13+`; `Svg` sem `"invert"`, lentes, overprint, ICC ou CMYK); `export_with_fidelity` bloqueia antes de gravar e valida o SHA-256 do perfil ICC dentro dos artefatos `.tdraw`, `.cdr` e `.pdf` (removendo o arquivo de staging se falhar); e `compare_rgba_images` mede ΔE00 e diferenças RGBA ignorando RGB oculto em pixels com `alpha == 0`.
- **TDD Red → Green.** Primeiro `cargo test --locked --offline -p grade-core --test fidelity` e `cargo test --locked --offline -p grade-connector-tracedraw --test d05_fidelity` falharam por API ausente (`E0432`). Antes das correções em `engine.rs` e `ops.rs`, `d05_fidelity` reproduziu em execução real os dois defeitos no worker: vazamento do perfil CMYK ICC sintético entre documentos (`[255, 115, 60]` observado em vez do ciano `[0, 168, 230]` de referência) e perda do perfil ICC no PDF (`InvalidArtifact` sob `PdfStandard::None`). Após as correções, passaram **7/7** testes em `grade-core/tests/fidelity.rs` e **5/5** em `grade-connector-tracedraw/tests/d05_fidelity.rs`.
- **Revisão independente somente leitura (18/12/2026).** Revisor em contexto separado apontou 15 achados (1 crítico, 6 altos, 6 médios, 2 baixos). Todos os achados funcionais e de cobertura foram corrigidos com testes de regressão: bloqueio de `Effect::Lens` em PDF (crítico), capacidades reais de `Cdr` (`v16+` ICC, sem spot nativo, `v13+` blend modes) com limpeza de staging inválido, encapsulamento de `VisualTolerances` e validação estrita de dimensões/métricas, cobertura completa de modelos de cor (`preserves_cmyk`, `Registration`, `Lab`, `GroupIsolationOrKnockout`, `BlendIf`), inspeção completa de símbolos/tabelas/efeitos/`Lens::Effects`, extração segura de `/DestOutputProfile` imune a `/Info` `/Title`, isolamento de `doc.fonts`, remoção de `"invert"` em SVG, invalidação em `approved_fidelity`, `has_valid_cmyk_icc()`, pixels `alpha == 0` em `compare_rgba_images` e eliminação de warnings duplicados em `apply_plan`. Para o achado 2 (isolamento de processo da `ADR-0002 v2`), removeu-se a rasterização `bitmap_effects::prepare` do processo host e exigiu-se verificação de `expected_revision_sha256`; a migração integral do parse de fidelidade para a resposta JSON-RPC do worker segue registrada como evolução pendente de `D07` para não alterar o contrato IPC `0.3.0-phase3` sem aprovação.
- **Gates finais locais (versão final, sem commit).** Executados sobre o diff final em Linux x86_64 (Rust `1.100.1`, `cargo-deny 0.19.0`): `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo clippy --workspace --all-targets --locked --offline -- -D warnings`, `cargo test --workspace --locked --offline` (**193 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados) e `git diff --check`. Zero novas dependências; `Cargo.toml`, `Cargo.lock`, `deny.toml`, `grade-connector-ipc` e `docs/referencias/` inalterados.
- **Limites e pendências.** Sem tolerâncias visuais homologadas de D05 (equivalência entre editores permanece explicitamente `Unverified`), sem execução real em CorelDRAW, Illustrator ou RIP físico, sem perfil de saída (`SAI-01`) nem autorização comercial (`VAL-04`), e migração da inspeção de fidelidade para dentro do contrato IPC pendente de `D07`. Revisão humana do diff, commit, PR e CI remota em Ubuntu e Windows pendentes.

O responsável revisou e aprovou o diff `faa8128` e autorizou a integração em 18/12/2026. O PR #24 foi integrado em `e346175` com verificações aprovadas [no PR](https://github.com/leowonidascdr/grade/actions/runs/50380458989) e [em main](https://github.com/leowonidascdr/grade/actions/runs/50385820520), em Ubuntu 24.04 e Windows 2022. A árvore integrada é idêntica à revisada.

## ENG-004 — Ensaio no RasterLink7 e Mimaki TS100-1600

Em 18/12/2026, o responsável relatou o ensaio real em RIP e impressora utilizando os seis arquivos de prova gerados no estudo [500 peças a 300 DPI e fidelidade de cor RGB](#eng-004--500-peças-a-300-dpi-e-fidelidade-de-cor-rgb) (`../grade-benchmarks/print300/provas`, peça `0001` `CAIO;7`, fora do Git): pares `01` (TraceDraw RGB integral com papel e BPC), `02` (TraceDraw RGB contínuo em 2 faixas com reinícios `RST0–RST7`) e `03` (caminho rápido anterior sem BPC em TurboJPEG), cada um sem e com perfil sRGB incorporado em `APP2`.

- **Equipamento e RIP:** impressora **Mimaki TS100-1600** com RIP **RasterLink7**.
- **Prévia no RasterLink7:** todos os 6 arquivos abriram sem erro e foram apresentados na cor adequada e esperada, sem diferença visível entre nenhum dos 6 arquivos.
- **Impressão física:** foram impressos `01-RGB.jpg` e `01-sRGB-ICC.jpg`, e ambos mantiveram a cor adequada na impressão.
- **Alcance e limites:** a verificação confirma no recorte testado a leitura pelo RasterLink7 dos arquivos gerados em faixas contínuas e em TurboJPEG, bem como a consistência de cor na TS100-1600 tanto sem perfil quanto com perfil sRGB incorporado (sem dupla conversão observada). Permanecem fora deste registro a impressão física dos pares `02` e `03`, parâmetros detalhados de mídia/tinta/perfil de saída/transferência térmica, medições instrumentais, artes fotográficas reais de cliente, definição final de regra de exportação de produção (`D08`/`SAI-01`) e homologação das tolerâncias visuais entre editores em `D05`.

## ENG-005 — Núcleo de saída, fila e estados de lote

Em 18/12/2026, Linux, branch `feat/eng-005-lote-nucleo`, diff local sobre `b4cf870`. SAI-01, LOT-01, LOT-03, REC-01, REC-03 e REC-04. Sem novas dependências e sem alteração do contrato IPC `0.3.0-phase3`.

- **Núcleo (`grade-core::batch`).** Implementados `OutputProfile`, `OutputFormat`, `OutputOrganization`, `NameToken`, `CollisionPolicy`, `LoadProfile`, `FailurePolicy`, `BatchJob`, `UnitWorkItem`, `PlannedFile`, `BatchProgress` e erros explícitos `BatchError`. Caminhos dinâmicos são sanitizados contra separadores e travessia (`..`), zeros à esquerda são preservados (`"07"`), colisões internas no mesmo lote são bloqueadas mesmo sob `OverwriteWithAuthorization`, a unidade só é confirmada quando todas as peças exigidas estão confirmadas e o reprocessamento seletivo recusa reiniciar unidades já confirmadas.
- **TDD Red → Green.** Primeiro `cargo test --locked -p grade-core --test batch` falhou pela ausência do módulo (`E0432`). Após implementar `crates/grade-core/src/batch.rs` e exportar em `lib.rs`, passaram **5/5** testes em `crates/grade-core/tests/batch.rs`.
- **Gates finais locais (versão final, sem commit).** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` (**198 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados) e `git diff --check`.
- **Limites e pendências.** Núcleo em memória, sem gravação em disco, checkpoints SQLite (`REC-02`/`D09`), execução real no TraceDraw (`LOT-02`/`D08`) ou autorização comercial (`VAL-04`). Revisão humana do diff, commit, PR e CI remota em Ubuntu e Windows pendentes.

O responsável revisou e aprovou o diff `9e17d62` e autorizou a integração em 18/12/2026. O PR #26 foi integrado em `8b4a57c` com verificações aprovadas no PR e [em main](https://github.com/leowonidascdr/grade/actions/runs/50407175649), em Ubuntu 24.04 e Windows 2022. A árvore integrada é idêntica à revisada.

## ENG-005 — Checkpoints SQLite e reconciliação pós-queda

Em 19/12/2026, Linux, branch `feat/eng-005-lote-reconciliacao`, diff local sobre `8b4a57c`. REC-02, REC-01, REC-03, D09 e aceites `J` e `K`. Sem novas dependências externas (`crates/grade-batch-store` reutiliza `rusqlite 0.44` `bundled` e `sha2 0.11` já presentes em `Cargo.lock`) e sem alteração do contrato IPC `0.3.0-phase3`.

- **Núcleo (`grade-core::batch`).** Adicionados `BatchSnapshot`, `BatchJob::snapshot`, `BatchJob::restore` (com validação estrita de invariantes: IDs sequenciais, caminhos relativos seguros, ausência de duplicatas, `overwrote_existing` somente sob `OverwriteWithAuthorization`, coerência de `final_path`, status de unidade/arquivo e `pre_cancel_status`), `FileStatus::NeedsReview { reason, staging_path }`, `ObservedFileState`, `FileReconciliationAction`, `BatchJob::plan_reconciliation` e `BatchJob::apply_reconciliation_results` (recalculando lotes pendentes somente após reconciliação). Sanitização reforçada contra separadores com travessia, espaços finais e nomes reservados do Windows (`CON`, `NUL`, `LPT1` etc.).
- **Adaptador SQLite e disco (`crates/grade-batch-store`).** Implementado `BatchStore` (`#![forbid(unsafe_code)]`) com SQLite `WAL` + `synchronous=FULL` + `PRAGMA foreign_keys=ON` + inicialização transacional de esquema (`user_version = 1`), leituras em transação `DEFERRED`, checkpoints incrementais O(1) (`stage_and_validate_file`, `publish_and_confirm_file`), reprocessamento com limpeza segura pós-commit (`reprocess_units`), promoção com `hard_link` / fallback atômico + `sync_all` cross-platform, e confinamento estrito ancorado em `destination_dir` rejeitando symlinks e junctions NTFS (`FILE_ATTRIBUTE_REPARSE_POINT`) inclusive em `.grade-staging`.
- **TDD Red → Green.** Primeiro `cargo test --offline -p grade-core --test batch` e `cargo test --offline -p grade-batch-store --test reconciliation` falharam por APIs ausentes (`E0432`/`E0599`). Após implementação, passaram os testes de snapshot/reconciliação pura e do store real.
- **Revisão independente somente leitura (19/12/2026).** Revisor em contexto separado apontou 17 achados (3 críticos, 6 altos, 6 médios, 2 baixos), todos tratados com testes de regressão: confinamento de `.grade-staging` ancorado em `destination_dir` antes de qualquer `create_dir`, retenção de `staging_path` em `NeedsReview`/`Failed` + `BatchStore::reprocess_units` eliminando órfãos e garantindo idempotência de `reconcile_job`, invariantes completos em `BatchJob::restore`, rejeição de reparse points/junctions no Windows e symlinks quebrados, clone-commit-swap impedindo dessincronização RAM/SQLite e clobbering de peça confirmada, proibição de promover staging em lote cancelado, eliminação de overflow em `decode_name_template` e casts `as i64`, recálculo de chunks em `reprocess_units`, normalização de `pre_cancel_status`, transações de leitura/esquema e checkpoint incremental O(1).
- **Gates finais locais (versão final, sem commit).** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` (**206 testes aprovados**, 0 falhas, 0 ignorados: 6/6 em `grade-core/tests/batch.rs` e 7/7 em `grade-batch-store/tests/reconciliation.rs`), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados) e `git diff --check`.
- **Integração.** O responsável aprovou e integrou o PR #27 (`8c944db`) em `main` no commit `c6259e6`.

## ENG-005 — Executor agnóstico de lotes e adaptador TraceDraw

Em 19/12/2026, Linux x86_64, Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/eng-005-executor-lote`, diff local sobre `c6259e6`. LOT-02, LOT-03, PLG-02, PLG-04, REC-01–04, VAL-01–04, SAI-01, D03, D05, D08, D09 e aceites `I`, `J`, `K` e `O`. Zero novas dependências externas e contrato IPC `0.3.0-phase3` inalterado.

- **Núcleo (`grade-core::batch`, `art`, `records`) e Store (`grade-batch-store`).** Adicionados `BatchJob::flag_file_for_review` (suspensão incondicional `PLG-04`), `BatchJob::suspend`, `BatchJob::release_unit_to_pending`, `build_approved_queue` (validando `ApprovalBook` vigente, `BatchPieceId` qualificado por vestimenta e rejeição de `record_id` duplicado), atomicidade estrita de Fase A/B em `classify_file_reconciliation` (nunca promovendo peça validada se houver irmã `Pending`/`Staged`/`Failed`/`NeedsReview`) e checkpoints O(1) (`checkpoint_job_state`, `checkpoint_unit_state`, `checkpoint_file_state`, `release_unit_to_pending`). Em `grade-connector-ipc`, exposta apenas `verified_file_sha256` (streaming 64 KiB com rejeição de symlinks/hardlinks/reparse points) sem alterar `protocol.rs`.
- **Executor agnóstico (`crates/grade-batch-runner`).** Crate novo (`#![forbid(unsafe_code)]`, dependente apenas de `grade-core` e `grade-batch-store`) com porta universal `PieceExecutor`, `BatchRunner`, `RunControl`, `ApprovalGuard` (verificando metadados vivos do registro, completude de peças da vestimenta, revisão do mestre e `AdaptationMode`), validação estrutural rigorosa `validate_artifact_bytes` para todos os 6 formatos (chunks PNG + `IDAT`/`IEND` + dimensões, marcadores JPEG + `SOF` + dimensões, PDF `startxref`/`%%EOF`, SVG, CDR RIFF/ZIP EOCD, TDRAW), controle adaptativo de carga/memória (`BalancedAuto`, `Performance`, `Economic`, agregação de pior telemetria por unidade sem dupla reciclagem) e relatório CSV rastreável (`REC-04` incluindo `failure_stage` e `warnings`).
- **Adaptador TraceDraw (`crates/grade-connector-tracedraw`).** Refatoração da composição validada compartilhada `compose_piece_with_inspection` (D03 + textos + D05) usada por prévia e produção em lote; `TraceDrawBatchExecutor` declara `[Pdf, Png, Svg, Cdr, Tdraw]` (recusando JPEG até extensão experimental futura do contrato), isola cópias em `SessionWorkspace` sem tocar o mestre, usa nomes distintos `"piece-composed.tdraw"` e `"piece-export.<ext>"`, fecha a sessão antes de remover o workspace (`Drop` seguro), verifica integridade do mestre via `verified_file_sha256`, faz sonda de vivacidade (`ping`) e diretório de sonda privado `0o700` com RAII, valida dimensões físicas das páginas exportadas (`.tdraw`/`.cdr` ±0,01 mm e `.png` ±1 px) e recusa o binário de produção sem autorização comercial (`VAL-04`).
- **TDD Red → Green.** Suítes escritas antes da implementação falharam nos símbolos ausentes (`E0432`/`E0599`) e passaram em verde: `grade-core/tests/batch.rs` (**9/9**), `grade-batch-store/tests/reconciliation.rs` (**10/10**), `grade-batch-runner/tests/runner.rs` (**6/6**) e `grade-connector-tracedraw/tests/batch_execution.rs` (**9/9**, incluindo **300 unidades reais em lotes de 10** concluídas em ~17 s em debug com `max_concurrent_temporaries <= 4`, 0 arquivos residuais em staging e mestre intacto; frente/costas mistas `O`; queda real de processo worker `PLG-04`; bloqueio D05; `.tdraw`/`.cdr`; `WarnAndReview` aprovado vs. não aprovado; recusa de symlink no mestre; e recusa do binário de produção `VAL-04`).
- **Revisão independente somente leitura (19/12/2026).** Revisor adversarial em contexto separado apontou 8 achados altos, 9 médios e 6 baixos. Todos os achados funcionais e de segurança foram corrigidos com testes de regressão: atomicidade Fase A na reconciliação multi-peça e rollback em pressão/auth na peça 2 (H1/H2), `verified_file_sha256` contra symlink/hardlink/FIFO no mestre reutilizado (H3), separação de nomes no export `.tdraw` (H4), verificação completa de metadados vivos/peças/adaptação por registro em `ApprovalGuard` e `BatchPieceId` qualificado por vestimenta (H5), inclusão de `LoadProfile::Performance` na redução adaptativa (H6), transição de `ContinueOnFailure` com falhas para `Paused` fora de `Running` (H7), gate de `WarnAndReview` e epsilon `1e-6` (H8), ordem de `Drop` de `ActiveMasterSession` (M1), `ProbeDir` privado `0o700` (M2), validação dimensional de saída `.tdraw`/`.cdr`/`.png` sem estado obsoleto (M3), endurecimento de `validate_artifact_bytes` nos 6 formatos (M4), rejeição de `record_id` duplicado (M5), prioridade de pausa/cancelamento/aborto sobre auth/worker (M6), agregação de telemetria multi-peça e numeração monotônica de lotes sem dupla reciclagem (M7), `ping` de vivacidade + limpeza pós-`apply_plan` + fontes ausentes/restritas/achados de fidelidade (M8), colunas `failure_stage`/`warnings` no CSV (M9) e higiene de `SessionGuard`/`RunnerConfig`/`checkpoint_unit_state` (L1–L5).
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**227 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados) e `git diff --check`.
- **Limites e pendências.** Autorização comercial de servidor (`VAL-04`/ENG-006), promoção experimental de JPEG e laboratório futuro de TIFF no contrato IPC (deliberação 19/12/2026), limiares definitivos de `D08`/`D09` com arquivos pesados reais e sensores de RAM nativos no Windows/macOS seguem em incrementos próprios.
- **Integração.** O responsável aprovou os commits `3df0626` e `3a1d000` (ajuste de `DirBuilder` para eliminar `unused_mut` no Windows após a rodada inicial [50479942140](https://github.com/leowonidascdr/grade/actions/runs/50479942140)) e autorizou a integração do [PR #28](https://github.com/leowonidascdr/grade/pull/28) em `main` no commit `c0870c5` (árvore idêntica à revisada), com CI aprovada em Ubuntu 24.04 e Windows 2022 [no PR](https://github.com/leowonidascdr/grade/actions/runs/50481267151) e [pós-merge em main](https://github.com/leowonidascdr/grade/actions/runs/50483471671).

## ENG-003 — Persistência global de catálogo, modelos e configurações (D01, Incremento 1)

Em 19/12/2026, Linux x86_64, Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/eng-003-persistencia-global`, diff local sobre `c0870c5`. D01, PRJ-01, CAT-01–07, TAM-01–04, MED-01–04, MOD-01 e [ADR-0003](../adr/0003-persistencia-local-d01.md). Zero novas dependências externas e contrato IPC `0.3.0-phase3` inalterado.

- **Documentação e deliberação (`D01`).** Criada [ADR-0003](../adr/0003-persistencia-local-d01.md) (indexada em `docs/adr/README.md`) e registrada a emenda funcional 1.5 em `docs/especificacoes/Grade_Especificacao_Funcional.txt` e `docs/especificacoes/MANIFESTO.md` (originais `.odt` 1.0 em `docs/referencias/` preservados sem alteração).
- **Núcleo puro (`grade-core`).** Adicionados snapshots e métodos validados `restore(...)` em `sizing.rs`, `catalog.rs`, `bindings.rs`, `areas.rs`, `elements.rs`, `grading.rs` e `art.rs`, além de `Library::revisions`, `Library::delete_revision` (opção 1: retenção integral, bloqueio `ArtError::RevisionInUse` enquanto houver projeto dependente e numeração monotônica que nunca reutiliza versões excluídas) e `catalog::normalize_search_key`. `grade-core` permanece 100% puro, sem I/O, sem SQLite e sem `serde`.
- **Banco global (`crates/grade-store`).** Novo crate `#![forbid(unsafe_code)]` reutilizando `rusqlite 0.44` (`bundled`), `serde 1`, `serde_json 1` e `sha2 0.11` já fixados em `Cargo.lock`: `GlobalStore` em SQLite `WAL` + `synchronous=FULL` + `PRAGMA foreign_keys=ON` + `PRAGMA application_id = 0x47524447` (`"GRDG"`), pré-voo somente leitura antes de ativar `WAL` (preservando byte a byte bancos de versões futuras e recusando bancos estrangeiros), backups consistentes via `VACUUM INTO` em arquivo temporário irmão verificados somente leitura e publicados sem sobrescrita (`hard_link` / fallback seguro), motor de migrações atômicas com backup automático pré-migração, rechecagem sob trava de escrita e `PRAGMA foreign_key_check` pré-commit, catálogo relacional normalizado com limite de profundidade de aninhamento (`64`), biblioteca de modelos com conferência SHA-256 e chave estrangeira `ON DELETE RESTRICT` contra `project_model_usage`, configurações do aplicativo e índice de projetos com renomeação livre preservando `project_id` e `db_filename` (com unicidade case-insensitive e bloqueio de nomes reservados do Windows).
- **TDD Red → Green.** Suítes [persistence_snapshots.rs](../../crates/grade-core/tests/persistence_snapshots.rs) e [global_store.rs](../../crates/grade-store/tests/global_store.rs) falharam inicialmente no Red (`E0432`/`E0599`) antes da implementação e passaram integralmente em verde (**5/5** em `grade-core/tests/persistence_snapshots.rs`, **2/2** unitários de migração em `grade-store/src/lib.rs` e **7/7** de integração em `grade-store/tests/global_store.rs`, além do teste `#[cfg(windows)]` de junction NTFS).
- **Revisão independente somente leitura (19/12/2026).** Revisor adversarial em contexto separado apontou 8 achados altos, 9 médios e 4 baixos. Todos os 21 achados foram corrigidos com testes de regressão: staging irmão + `hard_link` + verificação somente leitura + checagem de sidecars em backups (H1), pré-voo somente leitura + `application_id` dedicado + verificação de `sqlite_master` vazio em `user_version = 0` preservando byte a byte bancos de versão futura (H2), rechecagem de `user_version` sob `BEGIN IMMEDIATE` + `foreign_key_check` pré-commit + preservação de `backup_path` em erro de commit (H3), revalidação de `project_index` em `list_projects` (H4), bloqueio de nomes reservados do Windows/pontos finais/colisões case-insensitive em `db_filename` (H5), proteção contra wrap/efeito colateral de `NEXT_PIECE` e rejeição de `PieceId(usize::MAX)` (H6), rejeição de regressão de `next_version` e divergência de `model_key`/`canonical_name` (H7), checagem de `-journal` e rejeição de FIFOs/não-regulares em sidecars (H8), consistência de `Bindings::restore` (M1), validação de `SizeKey` em `overrides`/`SizeTable` (M2), bloqueio de nome somente com marcas combinantes em `Library::save` (M3), rejeição estrita de espaços de borda em `restore` e persistência do snapshot validado (M4), teto seguro de contadores de sequência contra loop infinito (M5), conferência de linha única atualizada em `save_settings`/`save_catalog` (M6), alinhamento de `projects_using_revision` e busca multi-termo em `search_projects` (M7), rejeição de `:memory:` e portabilidade de `ensure_safe_parent`/`sync_parent_dir` (M8), cobertura real de imagens > 400 KB e casos negativos (M9), além de `COALESCE(MAX(...), -1)` com `checked_add`, limite de profundidade de seções, índice em `project_model_usage(model_key, version)`, `(sha256, byte_len)` em passagem única e cabeçalho da revisão 1.5 (L1–L4).
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**241 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados) e `git diff --check`.
- **Limites e pendências.** Persistência individual por projeto (lista, variações, peças do projeto, aprovações e integração com lotes) e fluxo completo de reapontamento verificado por conteúdo (`MOD-04`) seguem no Incremento 2; interface gráfica e autorização comercial (`VAL-04`/ENG-006) seguem em frentes próprias.
- **Integração.** O responsável aprovou o commit `2b9a733` e autorizou a integração do [PR #29](https://github.com/leowonidascdr/grade/pull/29) em `main` no commit `e2cd276` (árvore idêntica à revisada), com CI aprovada em Ubuntu 24.04 e Windows 2022 [no PR](https://github.com/leowonidascdr/grade/actions/runs/50507901802) e [pós-merge em main](https://github.com/leowonidascdr/grade/actions/runs/50510111427).

## ENG-003 — Persistência individual por projeto e reapontamento verificado de artes (D01, Incremento 2)

Em 19/12/2026, Linux x86_64, Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/eng-003-persistencia-projetos`, diff local sobre `e2cd276`. D01, PRJ-01–04, LIS-01–04, MOD-01, MOD-04, VAL-01–03 e [ADR-0003](../adr/0003-persistencia-local-d01.md). Zero novas dependências externas e contrato IPC `0.3.0-phase3` inalterado.

- **Núcleo puro (`grade-core`).** Adicionados `CoverageSnapshot`/`Coverage::restore` (com validação de tolerância ULP e ausência de déficit de cobertura conforme D03), `MasterRelinkOutcome`/`Bindings::relink_master_candidate`, `Piece::relink_master_candidate` (atualizando também `Pattern::update_master_reference` nas peças de `Origin::BaseGrading` quando o SHA-256 coincide), `ProjectSnapshot`/`Project::snapshot`/`Project::restore`/`Project::referenced_model_revisions`, e `ApprovalBookSnapshot`/`ApprovalBook::snapshot`/`ApprovalBook::restore` (compartilhando o núcleo de validação 1-para-1 de decisões de texto `validate_text_decisions_core` e verificando coerência integral de registro, operação, origem/graduação, cobertura/layout, áreas, vínculos ordenados e fidelidade de prévia). Em `diff_reasons`, o reapontamento de arquivo movido com SHA-256 idêntico e `MasterStatus::Valid` preserva a aprovação vigente, enquanto qualquer divergência de conteúdo ou mudança de status invalida imediatamente com `MasterSourceChanged`.
- **Co-localização de lotes (`grade-batch-store`).** Exposta `ensure_batch_tables_tx` (fonte única da DDL de `batch_jobs`, `batch_units`, `batch_files`) e `BatchStore::open_colocated` com confinamento de caminho contra symlinks/junctions NTFS em todos os prefixos ancestrais e nos três sidecars (`-wal`, `-shm`, `-journal`), pré-voo somente leitura antes de ativar `WAL` (deixando bancos estrangeiros ou de versão futura byte a byte intocados), validação de `user_version == 1`, `application_id` compatível, tabelas obrigatórias e `integrity_check`/`foreign_key_check`.
- **Store individual e workspace (`crates/grade-store`).** Extraído motor SQLite compartilhado em `db.rs` (usado por `GlobalStore` e `ProjectStore` com verificação de tabelas obrigatórias na abertura), codec de aprovações em `project_codec.rs` (com `serde_json/float_roundtrip` garantindo roundtrip bit a bit exato de `f64` sem invalidar `Coverage` ao reabrir), `ProjectStore` (`PRAGMA application_id = 0x47524450` `"GRDP"`, `user_version = 1`, salvamento atômico conjunto de projeto e aprovações, `open_batch_store`, backup consistente via `VACUUM INTO` englobando projeto e lotes, `inspect_project_master_files` e `relink_piece_master_on_disk` atômico por vestimenta) e `WorkspaceStore` (coordenando `global.sqlite` e `projects/<project_id>.sqlite`, renomeação livre sem mover arquivos, travamento fail-safe de revisões de modelos em uso antes de gravar o projeto e exclusão segura com staging via arquivo temporário irmão antes de desregistrar).
- **TDD Red → Green.** Suítes [project_persistence_and_relink.rs](../../crates/grade-core/tests/project_persistence_and_relink.rs) e [project_store.rs](../../crates/grade-store/tests/project_store.rs) falharam inicialmente no Red (`E0432`/`E0599`) antes da implementação. A primeira execução do `project_store` revelou um desvio real de 1 ULP no parser decimal padrão do `serde_json` em `Coverage.excess.top` (`1.1368683772161603e-13` vs. `...05e-13`), resolvido de forma definitiva com `serde_json/float_roundtrip` (zero novas dependências em `Cargo.lock`). Passaram **6/6** testes em `grade-core/tests/project_persistence_and_relink.rs`, **11/11** em `grade-batch-store/tests/reconciliation.rs`, **3/3** unitários de migração em `grade-store` e **9/9** de integração em `grade-store/tests/project_store.rs` (além dos testes `#[cfg(windows)]` de junction NTFS).
- **Revisão independente somente leitura (19/12/2026).** Revisor adversarial em contexto separado apontou 2 achados críticos, 7 altos, 6 médios e 4 baixos. Todos os achados foram corrigidos com testes de regressão: confinamento completo de ancestrais/sidecars, pré-voo somente leitura e verificação de versão/tabelas/integridade em `BatchStore::open_colocated` (C1); verificação de segurança e staging prévio em `WorkspaceStore::delete_project` antes de desregistrar em `global.sqlite` para impedir perda de metadados/travas sob symlink ou arquivo aberto no Windows (C2); validação 1-para-1 completa de decisões de texto em `ApprovalBook::restore` (H1); validação cruzada completa de `record`, `size_bindings` ordenados/únicos, `Mold` em `ClipToMold`, paridade `operation`/`origin`/`coverage`/`layout`/`graded` e proibição de `needs_review` em `ApprovalBook::restore` (H2); invariantes hierárquicos de `ProductionRecord`, nomes/números sem espaços de borda e listas vazias de variações em `Project::restore` (H3); varredura completa de todos os prefixos ancestrais contra symlinks/junctions em `security.rs` (H4); recusa de banco de projeto ausente em `WorkspaceStore::open_project_store` sem criar arquivo vazio em disco (H5); travamento fail-safe de revisões de modelos em `global.sqlite` antes de gravar `ProjectStore` em `save_project` com pré-validação de `ApprovalBook` (H6); bloqueio de nomes reservados do Windows com espaço antes do ponto (`"CON .1"`) e uso de `is_symlink_or_reparse` + limpeza em `create_project` (H7); tolerância ULP e ausência de déficit de cobertura em `Coverage::restore` (M1); validação de `findings` e `Divergent` em `validate_preview_fidelity_snapshot` (M2); pré-checagem sem mutação em `relink_piece_master_file` e transação `IMMEDIATE` restrita a `project_artworks` em `relink_piece_master_on_disk` (M3); rejeição de aprovações órfãs sem `project_meta` (M4); checagem de tabelas obrigatórias na abertura em `db.rs` (M5); exigência de caminho absoluto em `inspect_master_file_on_disk` (M6); além de documentação em `Bindings::relink_master_candidate`, validação de metadados opcionais em `GlobalStore`, pré-checagem case-insensitive de `db_filename` e bloqueio de caracteres de controle em caminhos (L1–L4).
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**258 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados) e `git diff --check`.
- **Limites e pendências.** Interface gráfica, empacotamento/instalador e autorização comercial (`VAL-04`/ENG-006) seguem em frentes próprias. Revisão humana do diff, commit, PR e CI remota em Ubuntu 24.04 e Windows 2022 pendentes.
- **Integração.** Integrado pelo PR #30 em `main` no commit `725edf2` (`f69f099`).

## UI-01 — Fundação visual (`tokens.slint`, temas, Shell e `AboutSlint`)

Em 20/12/2026, Linux x86_64 (Wayland), Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/ui-01-fundacao-visual`, diff local sobre `main` (`725edf2`). Quarto documento de referência ([Grade_Especificacao_Interface_UX_Slint_v1.0.odt](../referencias/Grade_Especificacao_Interface_UX_Slint_v1.0.odt), SHA-256 `d58613c1b66e4707bcd6179a88de19b7d744cfa5fbfd5039957f5e9b155eb746`), [Especificação UI §§2–3, §7 e §8](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt), [Decisões tecnológicas §§1, 3.1 e 9](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt) e PRJ-03. `grade-core` e demais crates existentes permaneceram 100% inalterados; contrato IPC `0.3.0-phase3` inalterado.

- **Descarte da interface web e registro documental.** Removidos `crates/grade-lab-ui`, o auxiliar exclusivo `list_job_ids` em `grade-batch-store` e a branch vazia `lab/ui-estudo`, confirmando `main` (`725edf2`) verde antes de abrir `feat/ui-01-fundacao-visual`. Extraído o texto UTF-8 fiel [Grade_Especificacao_Interface_UX_Slint.txt](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt) a partir de `content.xml` sem modificar o `.odt` original, registrado em [MANIFESTO.md](../especificacoes/MANIFESTO.md) e aberta a fila ordenada `UI-01`–`UI-16` em [BACKLOG.md](BACKLOG.md#fila-oficial-ordenada-da-interface-slint-ui-01-a-ui-16) harmonizada com Emendas 1.1–1.5 (TraceDraw como 1.º editor, `CAT-08` dispensado e `D01` já integrada em `grade-store`).
- **Crate `crates/grade-ui-slint` e auditoria `cargo-deny`.** Adicionado `slint = "=1.19.1"` (`std`, `compat-1-2`, `backend-winit`, `renderer-femtovg` GPU OpenGL/GLES em Rust puro e `renderer-software` fallback CPU), `slint-build = "=1.19.1"`, `fontique = "=0.12.0"` (`fontconfig-dlopen` no Linux para compilar sem `libfontconfig-dev`) e `i-slint-backend-testing = "=1.19.1"` em `dev-dependencies`. Atualizado [deny.toml](../../deny.toml) com aprovação explícita do responsável: exceções fixadas por pacote/versão para `LicenseRef-Slint-Royalty-free-2.0` (com atribuição obrigatória `AboutSlint`), transitivas permissivas revisadas (`BSL-1.0`, `ISC`, `Zlib`, `Unicode-3.0`) e os cinco advisories informativos `unmaintained` sem CVE nem `unsound` (`RUSTSEC-2026-0543` `chrono`, `RUSTSEC-2026-0441` `pin-utils`, `RUSTSEC-2026-0370` `zvariant`, `RUSTSEC-2026-0371` `zbus_names`, `RUSTSEC-2026-0372` `zvariant_derive`).
- **Fundação visual e fronteira hexagonal.** Implementados `ui/tokens.slint` (escala Zinc Claro/Escuro, `ThemeMode`, `MotionProfile`, `Palette.color-scheme`), `ui/contracts.slint`, primitivas `GButton` (com estado bloqueado explicável e anel de foco `2px`), `GSegmentedThree` (com navegação por setas sincronizando foco e seleção) e `GDrawer` (`320px` retrátil sem reflow durante animação), Shell Global (`SideRail` 64px, `TopBar` com 4 etapas e bloqueios explicáveis `PRJ-03`, `StatusIsland` 32px listando `TraceDraw: Desconectado` e `GAboutDialog` com `AboutSlint` legível em todas as 6 combinações SO × Tema e foco modal aprisionado), ícones SVG monocromáticos e o coordenador Rust `src/shell_vm.rs` (`#![forbid(unsafe_code)]`).
- **Testes automatizados e inspeção visual por software.** Passaram **8/8** testes headless em [ui_01_foundation.rs](../../crates/grade-ui-slint/tests/ui_01_foundation.rs) (reatividade de `Palette.color-scheme` em `ThemeMode::System` e overrides Claro/Escuro; progressão real de largura do `GDrawer` em `Full` 180 ms, `Reduced` 80 ms e `Off` 0 ms; `AboutSlint`, aprisionamento modal de `Tab`/`Shift+Tab` e bloqueio de atalhos de fundo; `Ctrl+Shift+P` e `Ctrl+1..4` na abertura e após fechamento por clique; setas esquerda/direita em `GSegmentedThree`; bloqueios explicáveis `PRJ-03`; travessia completa por `Tab`/`Shift+Tab`/`Enter`/`Space`/`Esc`; e invariantes proibindo `drop-shadow`, `backdrop-blur` e uso indevido de violeta `Tokens.sim-*`) e **1/1** teste de renderização real por software em [software_render_parity.rs](../../crates/grade-ui-slint/tests/software_render_parity.rs) validando todas as 6 combinações `(SO Claro/Escuro) × (Tema Sistema/Claro/Escuro)`, contraste real de pixels do `AboutSlint`, abertura do `GDrawer` e resoluções `1280×720` e `1920×1080`. Quadros PNG `1280×720` foram inspecionados visualmente, corrigindo o alinhamento vertical de ícones/badges em `TopBar`, `GButton`, `StatusIsland` e `GAboutDialog`.
- **Revisão independente somente leitura (20/12/2026).** Revisor em contexto separado contra o Checklist 8.3 reportou 0 achados críticos, 3 altos, 3 médios e 3 baixos — todos corrigidos com testes de regressão: aprisionamento de foco e bloqueio de `Ctrl+Shift+P`/`Ctrl+1..4` em `GAboutDialog` (H1); foco inicial em `window-keys` e restauração após desmontar controles de overlays/avisos sem roubar foco ao dispensar aviso por `Esc` (H2); avanço de foco nas setas de `GSegmentedThree` (H3); remoção de `system-dark` mantendo `Tokens.is-dark` fiel ao Código 3.1 e exercitando `Palette.color-scheme` real nos testes (M1); contraste AAA do círculo ativo em `StageStep` via `Tokens.text-inverse` (M2); cobertura completa das 6 combinações SO × Tema com contraste de `AboutSlint` e progressão de largura do `GDrawer` (M3); atalhos `Ctrl+1..4` (L1), largura fixa `320px` interna no `GDrawer` eliminando reflow e remoção de propriedade morta (L2), e ícone geométrico `alert-triangle.svg` no banner de aviso, `overflow: elide` com `Tokens.font-xs` no `SideRail` e fonte única para `TECHNICAL_STAGE_LOCK_REASON` (L3).
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração de código: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**267 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, incluindo a verificação nos 4 alvos `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `x86_64-apple-darwin` e `aarch64-apple-darwin`) e `git diff --check`.
- **Integração.** O responsável concluiu o ensaio visual e aprovou a árvore idêntica ao commit `21e454f` em 20/12/2026, autorizando a integração do [PR #31](https://github.com/leowonidascdr/grade/pull/31) em `main` no commit `c68c15d` (árvore confirmada idêntica por `git diff --exit-code 21e454f c68c15d`), com os cinco gates aprovados em Ubuntu 24.04 e Windows 2022 [no PR](https://github.com/leowonidascdr/grade/actions/runs/50618938371) e [pós-merge em main](https://github.com/leowonidascdr/grade/actions/runs/50622054411).
- **Limites mantidos.** Sem persistência de projetos (`UI-03`), conexão/simulação real de editor (`UI-02`), autorização comercial (`VAL-04`/`UI-15`) ou homologação nativa em macOS (fora da matriz de CI por decisão de 15/12/2026).

## UI-02 — Editor e Diagnóstico, `GStatusIsland` completa e Modo Simulação

Em 20/12/2026, Linux x86_64 (Wayland), Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/ui-02-editor-diagnostico`, diff local sobre `main` (`c68c15d`). Requisitos `PLG-01`, `PLG-04`, `LOT-04`, `D07`, [Especificação UI §§2.3, 3.2, 6.3, 7 e 8](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt), Emenda 1.1 e [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md). **Zero novas dependências externas** (apenas vínculo interno `grade-ui-slint -> grade-connector-ipc`); `grade-core`, `grade-store`, `grade-batch-store`, `grade-batch-runner`, `grade-connector-tracedraw`, `deny.toml`, `docs/referencias/` e contrato IPC `0.3.0-phase3` inalterados.

- **Porta IPC e coordenador off-UI-thread (`crates/grade-ui-slint`).** Implementada a porta hexagonal `editor_port.rs` (`EditorDiagnosticPort`, `IpcTraceDrawPort` com descoberta segura ao lado do executável ou `GRADE_TRACEDRAW_CONNECTOR_BIN` absoluto, `TempSessionDir` canônico com retry em `AlreadyExists` e verificação anti-symlink/reparse/inode no `Drop`, casamento exaustivo de `SessionState` e preservação integral de `stderr` em falhas/encerramento) e o coordenador `editor_vm.rs` (`#![forbid(unsafe_code)]`) em thread dedicada com caixa de comandos coalescida, geração monotônica (evitando sobrescrita por handshakes tardios), isolamento de panic, proteção contra duplo `ping`, exclusão mútua estrita entre sessão real e simulação (sem vazamento de `stderr` entre modos/editores) e encerramento cooperativo via `EditorControllerHandle::shutdown` em `main.rs`.
- **Interface *Editor e Diagnóstico*, `SimulationBanner` e `GStatusIsland`.** Criadas `ui/views/editor_view.slint` (seletor na ordem oficial `1. TraceDraw → 2. CorelDRAW → 3. Adobe Illustrator`, projeção pura de disponibilidade via `editor-can-connect` / `editor-connect-blocked-reason`, selos redundantes cor + símbolo geométrico + texto, aviso explícito de preservação `PLG-04` em queda de sessão, metadados monoespaçados, `ListView` virtualizada de capacidades e painel `ScrollView` de `stderr`), `ui/shell/simulation_banner.slint` (faixa exclusiva violeta fixada no topo de Conferência e Produção com troca da ação principal para *Iniciar simulação*) e `ui/shell/status_island.slint` completa com `StatusIslandPopover` posicionado acima da barra de 32 px para Editor, Recursos e Licença, captura inicial de foco e fechamento por `Esc`/clique externo/atalhos.
- **Melhoria no supervisor IPC (`grade-connector-ipc/src/supervisor.rs`).** Corrigida a leitura de `stderr` (que antes bloqueava em `read_to_end` até EOF) para streaming incremental O(N) com retry em `EINTR`, drenagem contínua acima de 64 KiB evitando `SIGPIPE`/`EPIPE` no worker, espera limitada (100 ms) de flush pós-término, `connect_with_diagnostics`/`close_with_diagnostics` retrocompatíveis e sanitizador compartilhado `sanitize_diagnostic_text` idempotente (ECMA-48 CSI `0x20..=0x3F`, OSC/DCS limitados por nova linha, remoção de C1 e controles Unicode Bidi).
- **TDD Red → Green, ensaio com TraceDraw real e inspeção visual.** A suíte [ui_02_editor.rs](../../crates/grade-ui-slint/tests/ui_02_editor.rs) falhou no Red (`E0432`) antes da implementação; após implementação e ajustes, passaram **12/12** testes em `ui_02_editor.rs`, **8/8** em [ui_01_foundation.rs](../../crates/grade-ui-slint/tests/ui_01_foundation.rs) (com atualização justificada da contagem de Tab stops da `StatusIsland` de 2 para 4 controles interativos e lista estrita dos 4 arquivos autorizados a usar `Tokens.sim-*`), **1/1** em [software_render_parity.rs](../../crates/grade-ui-slint/tests/software_render_parity.rs) (verificando pixels exatos da `SimulationBanner` em Claro `#f5f3ff` e Escuro `#2e1065` e do `StatusIslandPopover` sobre a barra de 32 px) e **22/22** em `grade-connector-ipc`. Em ensaio ponta a ponta contra o executável real `target/debug/grade-connector-tracedraw`, o handshake e `ping` executaram com `tracedraw 0.60.0 (03e60a94)`, contrato `0.3.0-phase3`, `Ping #1 · 0,16 ms · 90 B` e matriz real `3 confirmadas · 1 não verificada · 4 indisponíveis` (`VAL-04`). Cinco quadros PNG `1280×720` renderizados por software (Conectado Claro/Escuro, Queda `PLG-04` Escuro, Simulação Claro e Conferência com `SimulationBanner` + Popover Escuro) foram inspecionados visualmente, corrigindo margem da barra de rolagem na lista de capacidades, ícone informativo na dica de simulação e símbolo geométrico no badge do popover.
- **Revisão independente somente leitura (20/12/2026).** Revisor adversarial em contexto isolado contra o Checklist 8.3 reportou 0 achados críticos, 7 altos, 7 médios e 5 baixos. Todos os achados funcionais, de concorrência, foco, segurança e cobertura foram corrigidos com testes de regressão: `blocked-clicked` no botão `Conectar` do `StatusIslandPopover` (H1); restauração de foco `restore-window-focus` em desmontagens de botões/overlays/views e fechamento do popover por atalhos (H2/L3); caixa coalescida + `catch_unwind` eliminando descarte silencioso e travamento de estado (H3); `EditorControllerHandle::shutdown` juntando a thread IPC no encerramento de `main.rs` (H4); drenagem contínua acima de 64 KiB, retry em `EINTR`, flush limitado e preservação de `stderr` em falha/fechamento no supervisor (H5); casamento exaustivo de `SessionState::{Unavailable, Disconnected, Simulated}` (H6); `preserve_stderr` bloqueando vazamento de logs entre sessão real e Simulação/CorelDRAW (H7); `TempSessionDir` canônico com retry e guarda anti-symlink/reparse/inode (M1); coalescência contra duplo `ping` em queda (M2); retorno antecipado preservando `SessionDropped`/`Incompatible` ao clicar na aba já ativa (M3); sanitizador streaming ECMA-48/OSC/Bidi idempotente O(N) (M4/L2); `GRADE_TRACEDRAW_CONNECTOR_BIN` absoluto e fallback de pasta-avó restrito a `debug_assertions` (`deps`/`examples`) (M5); projeção pura de `editor-can-connect`/`editor-connect-blocked-reason` eliminando regras de editor em `.slint` (M6); foco inicial no `StatusIslandPopover` (M7); sanitização de metadados externos (L1); e reforço de asserts + guarda RAII de pasta temporária nos testes (L4).
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração de código: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**281 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, incluindo verificação nos 4 alvos `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `x86_64-apple-darwin` e `aarch64-apple-darwin`) e `git diff --check`.
- **Integração.** O responsável aprovou a árvore idêntica ao commit `c140c9d` em 20/12/2026 e autorizou a integração do [PR #32](https://github.com/leowonidascdr/grade/pull/32) em `main` no commit `67dab2c` (árvore confirmada idêntica por `git diff --exit-code c140c9d 67dab2c`), com os cinco gates aprovados em Ubuntu 24.04 e Windows 2022 [no PR](https://github.com/leowonidascdr/grade/actions/runs/50628178336) e [pós-merge em main](https://github.com/leowonidascdr/grade/actions/runs/50630841727).
- **Limites mantidos.** Sem projetos/persistência (`UI-03`), catálogo (`UI-04`), importação/lista (`UI-05`/`UI-06`), conectores reais para CorelDRAW/Illustrator, autorização comercial (`VAL-04`/`UI-15`) ou homologação nativa em macOS (fora da matriz de CI por decisão de 15/12/2026).

## UI-03 — Tela *Projetos*, Diálogo *Novo Projeto* e persistência SQLite local

Em 20/12/2026, Linux x86_64, Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/ui-03-projetos`, diff local sobre `main` (`67dab2c`). Requisitos `PRJ-01`, `PRJ-02`, `PRJ-03`, `CAT-01`, `CAT-04`, `U01`, `D01` ([ADR-0003](../adr/0003-persistencia-local-d01.md)), [Especificação UI §§2–4, 6.2, 7.3 e 8](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt) e Emendas 1.1–1.5 (`CAT-08` mantido dispensado). **Zero novas dependências externas** (apenas vínculos internos `grade-ui-slint -> grade-core` e `grade-ui-slint -> grade-store` no `Cargo.lock`, confirmado por `git diff Cargo.lock` e `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked`, mantendo isolamento total frente a `tracedraw-*` e `grade-connector-tracedraw`); `grade-core`, `grade-store`, `grade-connector-ipc`, `deny.toml` e contrato IPC `0.3.0-phase3` inalterados.

- **Porta SQLite e coordenador off-UI-thread (`crates/grade-ui-slint`).** Implementada a porta `workspace_port.rs` (`#![forbid(unsafe_code)]`, `WorkspacePersistencePort`, `SqliteWorkspacePort` com `open_at`, `default_user_workspace` respeitando `GRADE_DATA_DIR` absoluto ou diretório local do SO e `open_ephemeral` com `TempWorkspaceDir` anti-symlink/reparse/inode; alocação segura de `ProjectId` livre diante de bancos corrompidos ou arquivos órfãos; filtro único via `normalize_search_key`; e criação atômica de seção/vestimenta sobre o catálogo autoritativo em `global.sqlite`) e o coordenador `workspace_vm.rs` (`#![forbid(unsafe_code)]`) em thread `grade-workspace-io` com guarda `Arc<WorkspaceWorkerGuard>` (juntando a thread e removendo diretórios temporários automaticamente no `Drop` de `MainWindow`), trava `in_flight_mutation` contra duplo envio, gerações monotônicas por diálogo/abertura, coalescência de buscas na fila, isolamento `catch_unwind`, sanitização de diagnósticos/metadados contra controles/Bidi e redirecionamento seguro ao excluir o projeto ativo.
- **Interface *Projetos*, diálogos modais e trava viva `PRJ-03`.** Criados `ui/primitives/g_input.slint` (anel de foco `2px`, estado de erro e limpeza imediata no `edited`), `ui/views/projects_view.slint` (barra de busca por nome sem filtros artificiais de status, contagem real monoespaçada, estado de falha com *Tentar novamente*, estado vazio de busca com *Limpar busca*, `ListView` com margem `12px` para barra de rolagem, selos redundantes cor + símbolo + texto, bloqueio explicável em bancos corrompidos e ações *Abrir*/*Continuar*, *Renomear* e *Excluir*) e `ui/views/project_dialogs.slint` (`NewProjectDialog` com metadados, editor preferencial opcional sem abrir sessão, navegador multinível com `< Voltar`, pílulas removíveis, alternância in-place preservando foco de teclado e cadastro contextual `CAT-04`; `RenameProjectDialog` preservando `project_id` e `.sqlite`; e `DeleteProjectDialog` com foco inicial seguro em *Cancelar*). Atualizados `ui/shell/top_bar.slint` (botão *Renomear* para projeto ativo com `overflow: elide`), `ui/primitives/g_drawer.slint` (`overflow: elide` no título), `ui/shell/about_dialog.slint` (`focus-tick`), `ui/main.slint` (`any-modal-open` bloqueando atalhos de fundo e contendo vazamento de foco, resumo honesto na Etapa 1 *Demanda* e migração dos controles de aparência/movimento para *Preferências e Sobre*) e `src/shell_vm.rs`.
- **TDD Red → Green e inspeção visual por software.** A suíte [ui_03_projects.rs](../../crates/grade-ui-slint/tests/ui_03_projects.rs) falhou no Red (`E0432`/`E0433`) antes da implementação e passou em verde com **10/10** testes cobrindo `U01` ponta a ponta com reabertura em disco, `PRJ-01`/`PRJ-03` (busca, desbloqueio de etapas técnicas e renomeação preservando `project_id`/`db_filename`), `CAT-04` (cadastro contextual preservando rascunho), criação atômica sem sobrescrita em corrida de inicialização e rollback em erro, banco corrompido + arquivo órfão + rejeição de caracteres de controle/Bidi, guarda de duplo envio `busy` + cancelamento durante operação + recuperação `catch_unwind` + retry de erro de carga, redirecionamento de exclusão do projeto ativo a partir da Etapa 2, avanço real de `Tab` e aprisionamento de `Tab`/`Shift+Tab` nos modais, execução estritamente fora da thread de UI (§7.3) e limpeza completa de diretórios temporários efêmeros no `Drop` (0 diretórios residuais em `/tmp`). Também passaram **8/8** em [ui_01_foundation.rs](../../crates/grade-ui-slint/tests/ui_01_foundation.rs) (alinhado para acessar Tema/Movimento/Sobre/Ação bloqueada em *Preferências e Sobre* e clicar o botão *Fechar* real do `GDrawer`), **12/12** em [ui_02_editor.rs](../../crates/grade-ui-slint/tests/ui_02_editor.rs) e **1/1** em [software_render_parity.rs](../../crates/grade-ui-slint/tests/software_render_parity.rs) (expandido para validar `ProjectsView`, `NewProjectDialog`, `RenameProjectDialog` e `DeleteProjectDialog` em Claro e Escuro no renderizador por software). Seis quadros PNG `1280×720` renderizados por software (Projetos Claro/Escuro, Novo Projeto Claro/Escuro, Renomear Claro, Excluir Escuro e Demanda ativa + `GDrawer` Claro) foram inspecionados visualmente; a inspeção detectou e corrigiu o colapso de largura do `GInput` na barra de busca (com assert de regressão `width >= 400.0`), espaçamento vertical dos campos nos diálogos, largura dos itens no `ScrollView` do catálogo e elipse no título do `GDrawer`.
- **Revisão independente somente leitura em duas rodadas (20/12/2026).** A primeira rodada em contexto isolado contra o Checklist 8.3 apontou 2 achados críticos, 5 altos, 6 médios e 2 baixos — todos corrigidos com testes de regressão: criação atômica no catálogo em disco sem sobrescrita otimista (C1); passagem de `ProjectDraft` e alocação livre de `ProjectId` diante de bancos corrompidos/órfãos (C2); trava `busy` de duplo envio (H1); gerações monotônicas, coalescência de busca e `projects_busy` derivado da fila real (H2); reset de `active_stage` e redirecionamento ao excluir o projeto ativo (H3); guarda `Drop` eliminando vazamento da thread e de diretórios `/tmp/grade-ui-workspace-*` (H4); aprisionamento de foco modal, bloqueio de modais empilhados e recuperação de foco em botões desmontados (H5); limpeza de erros no `GInput::edited` (M1); sanitização de `corrupted_reason` e bloqueio de controles/Bidi (M2); limpeza de aviso `PRJ-03` obsoleto ao abrir/criar projeto (M3); remoção de mutação direta em `.slint` com `draft-catalog-notice` dedicado e bloqueio explicável de `+ Vestimenta` na raiz (M4); cartão de erro com *Tentar novamente* sem falso estado vazio (M5); cobertura completa de testes (M6); `min-width: 0px` em textos com elipse, eliminação de cache morto/consulta dupla, `plural(u64)` e `projects-search-active` ignorando espaços (L1–L2). A segunda rodada de verificação confirmou todos os itens anteriores e identificou 1 regressão residual de `Tab` no `NewProjectDialog` + foco no `CatalogGarmentRow::toggle` (R1), 1 caso de borda em `ProjectOpened` ao trocar de utilitário durante abertura (R2) e restauração de foco no redirecionamento assíncrono de exclusão (R3) — todos corrigidos e comprovados com novos testes (avanço real de `Tab` para o campo Cliente, `Space` preservando foco na linha de vestimenta, não sequestro de `Editor` e redirecionamento assíncrono a partir da Etapa 2).
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração de código: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`, `cargo test --workspace --offline --locked` (**291 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, incluindo os 4 alvos `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `x86_64-apple-darwin` e `aarch64-apple-darwin`), `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked`, `cargo build --offline --locked -p grade-ui-slint -p grade-connector-tracedraw --bin grade-ui-slint --bin grade-connector-tracedraw` e `git diff --check`.
- **Integração.** O responsável aprovou o `UI-03` e o [PR #33](https://github.com/leowonidascdr/grade/pull/33) foi integrado em `main` no commit `90e1b60` (árvore confirmada idêntica ao commit `bf5afde` por `git diff --exit-code bf5afde 90e1b60`), com os cinco gates aprovados em Ubuntu 24.04 e Windows 2022 [no PR](https://github.com/leowonidascdr/grade/actions/runs/50661053883) e [pós-merge em main](https://github.com/leowonidascdr/grade/actions/runs/50663522289).
- **Limites mantidos.** Sem tela dedicada de gestão do catálogo (`UI-04`), importação CSV/XLSX (`UI-05`), lista virtualizada de demanda (`UI-06`), tamanhos/medidas (`UI-07`) ou homologação nativa em macOS (fora da matriz de CI por decisão de 15/12/2026).

## UI-04 — Tela *Catálogo Hierárquico*, `GTreeSearchSelect` e `GHoldConfirmButton`

Em 26/12/2026, Linux x86_64, Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/ui-04-catalogo-hierarquico`, diff local sobre `main` (`90e1b60`). Requisitos `CAT-01`–`CAT-07`, `U02`–`U04`, [Especificação UI §§2–4, 3.5, 4.3, 7 e 8](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt) e Emendas 1.1–1.5 (`CAT-08` mantido formalmente dispensado). **Zero novas dependências externas** (`crates/grade-ui-slint/Cargo.toml` adiciona apenas vínculo ao `image 0.25.10` já travado em `Cargo.lock` com `default-features = false` e `features = ["png", "jpeg", "webp"]`, 1 linha em `git diff Cargo.lock`; `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked` confirma isolamento total frente a `tracedraw-*` e `grade-connector-tracedraw`); `grade-core`, `grade-store`, `grade-connector-ipc`, `deny.toml`, `docs/referencias/` e contrato IPC `0.3.0-phase3` 100% inalterados.

- **Ícones, cache de miniaturas e porta SQLite off-UI-thread (`crates/grade-ui-slint`).** Adicionados `src/catalog_icons.rs` (24 ícones Lucide SVG monocromáticos com busca em português e expansão a partir de 8 resultados, validação/decodificação PNG/JPEG/WebP limitada a `400 KB`, `2048×2048` px e `24 MiB`, e `build_catalog_thumbnail_map` pré-decodificando miniaturas `<= 48×48` RGBA estritamente na thread trabalhadora com projeção `O(1)` na UI), `src/catalog_vm.rs` (estado e projeção pura da tela, trilha limitada com elipse para árvores profundas `> 3` níveis, `ListView` unificada/virtualizada do nível atual, `GTreeSearchSelect` com deslocamento `Y` por linha para auto-scroll, atualização de modelos in-place preservando foco, guarda fail-safe de exclusão e selo `"▲ Uso não verificado"` quando houver projeto corrompido/ilegível), extensões em `src/workspace_port.rs` (contagem de uso de vestimentas por projetos salvos + contagem de projetos ilegíveis, gravação atômica de rascunhos de criação/edição/movimentação e exclusão fail-safe no `WorkspaceStore`, e leitura de imagem endurecida contra TOCTOU/symlinks/reparse points com `OpenOptions` + `FILE_FLAG_OPEN_REPARSE_POINT` no Windows + conferência pós-abertura de metadados/inode + `Read::take`) e integração completa em `src/workspace_vm.rs` (comandos/eventos off-thread em `grade-workspace-io`, guarda `in_flight_mutation`, `still_current` contra respostas tardias, sincronização imediata de renomeações no projeto ativo e limpeza de consulta no `GTreeSearchSelect`).
- **Componentes reutilizáveis e interface (`crates/grade-ui-slint/ui`).** Criados 24 SVGs monocromáticos em `ui/icons/`, `ui/primitives/catalog_item_icon.slint`, `ui/primitives/g_tree_search_select.slint` (`ListView` virtualizada com `capture-key-pressed` para `↑`/`↓`/`Return`/`Escape` antes do `TextInput`, auto-scroll via `content-y`, legenda de caminho completo e limpeza de busca vazia), `ui/primitives/g_hold_confirm_button.slint` (verificação de `PointerEventKind.cancel` antes de `PointerEventButton.left`, cancelamento ao arrastar fora dos limites, barra inferior de progresso `4 px` com alto contraste em Claro/Escuro e confirmação em 2 etapas no teclado com desarme por `Esc`/foco/bloqueio), `ui/views/catalog_view.slint` (layout em 2 painéis com cabeçalho/avisos/erros/rodapé fixos fora da rolagem, `padding-right` para barra de rolagem, arrastar-e-soltar para mover seção pai com validação de limites horizontais e cancelamento, e *Zona Destrutiva* fisicamente separada) e `ui/views/catalog_delete_dialog.slint` (modal com aprisionamento de `Tab`/`Shift+Tab`, foco inicial seguro em *Cancelar*, aviso de irreversibilidade e escopo). Atualizados `ui/contracts.slint`, `ui/views/project_dialogs.slint` (exibindo ícones Lucide e miniaturas do catálogo no *Novo Projeto*), `ui/main.slint` (`any-modal-open`, pilha de prioridade de `Esc` e `window-keys.has-focus` no fallback de setas) e `src/shell_vm.rs`.
- **TDD Red → Green e inspeção visual por software.** A suíte [ui_04_catalog.rs](../../crates/grade-ui-slint/tests/ui_04_catalog.rs) falhou inicialmente no Red (`E0407`/`E0432`/`E0599`/`E0609`) antes da implementação e passou em verde com **8/8** testes cobrindo: `CAT-02`/`CAT-04` (navegação por nível, breadcrumbs, separação Entrar vs. Editar, validação de criação e grupo `Padrão`), `U02`/`CAT-03` (busca multi-termo sem acentos preservando ramos ancestrais únicos e navegação por setas/Enter/Esc), `U03`/`CAT-05`/`CAT-06` (edição e movimentação reversíveis em rascunho, ícones Lucide, validação/upload/remoção de imagem PNG/JPEG/WebP, bloqueio de ciclos/colisões e propagação ao *Novo Projeto*), `U04`/`CAT-07` (bloqueio de seção não vazia, vestimenta em uso, última vestimenta e banco de projeto corrompido fail-safe, além de clique curto vs. manutenção contínua e 2× `Enter` no `GHoldConfirmButton`), execução estritamente off-UI-thread + aprisionamento modal + `Esc` em rascunho sujo + invariante anti-`CAT-08`, resiliência a exclusões obsoletas e panic do worker, e todas as regressões da revisão independente (incluindo cancelamento/arraste fora do `GHoldConfirmButton`, arrastar-e-soltar no `CatalogView`, árvores com 5 níveis e sincronização do cabeçalho do projeto ativo). Também passaram **8/8** em [ui_01_foundation.rs](../../crates/grade-ui-slint/tests/ui_01_foundation.rs) (confirmando 0 `drop-shadow`, 0 `backdrop-blur` e 0 uso indevido de `Tokens.sim-*`), **12/12** em [ui_02_editor.rs](../../crates/grade-ui-slint/tests/ui_02_editor.rs), **10/10** em [ui_03_projects.rs](../../crates/grade-ui-slint/tests/ui_03_projects.rs) e **1/1** em [software_render_parity.rs](../../crates/grade-ui-slint/tests/software_render_parity.rs) (expandido para renderizar `CatalogView`, `GTreeSearchSelect`, `CatalogDeleteDialog` e `GHoldConfirmButton` em Claro e Escuro com renderizador CPU real). Seis quadros PNG `1280×720` renderizados por software (Catálogo Claro/Escuro, Busca em Árvore Claro/Escuro e Diálogo de Exclusão Claro/Escuro, fora do Git) foram inspecionados visualmente, orientando os ajustes de margem da barra de rolagem, espaçamento vertical do painel direito em `1280×720` e contraste da barra de progresso do `GHoldConfirmButton`.
- **Revisão independente somente leitura (25/12/2026).** Revisor adversarial em contexto isolado contra o Checklist 8.3 e a especificação funcional/UI reportou 1 achado crítico, 7 altos, 6 médios e 1 baixo — **todos os 15 corrigidos** com testes de regressão: aborto imediato do `GHoldConfirmButton` em `PointerEventKind.cancel` (checado antes de `PointerEventButton.left`) e saída dos limites do botão + desarme ao perder foco/bloquear (C1); eliminação de decodificação síncrona de imagem na thread de UI via pré-decodificação em `workspace_port.rs` e cache `O(1)` (H1); atualização direcionada apenas do painel de rascunho ao trocar aba/ícone/nome preservando foco e evitando re-projeções completas (H2); guarda `in_flight_mutation`, `still_current` e bloqueio dos botões *Editar* enquanto ocupado (H3); auto-scroll na `ListView` virtualizada do `GTreeSearchSelect` via `content-y` sem aviso de depreciação (H4); limpeza da consulta transitória ao confirmar ou cancelar com `Esc` no `GTreeSearchSelect` (H5); leitura de imagem endurecida contra TOCTOU/symlinks/reparse points no Unix e Windows com limites de dimensão/memória e cobertura de JPEG/WebP/PNG corrompido (H6); cancelamento e checagem horizontal no arrastar-e-soltar de `Seção pai` (H7); fixação dos banners de aviso/erro fora da rolagem com *Descartar* como ação secundária reversível (M1); alto contraste da barra de progresso 4 px em Claro e Escuro no `GHoldConfirmButton` (M2); recuperação de foco ao desmontar banners/botões e guarda `window-keys.has-focus` no fallback global de setas (M3); banner explícito de erro/retentativa sem falso estado vazio e selo `"▲ Uso não verificado"` com bloqueio fail-safe diante de projetos corrompidos (M4); `ListView` virtualizada para o nível do catálogo e colapso de breadcrumbs para árvores profundas `> 3` níveis (M5); remoção de avisos de depreciação/clippy e limpeza de propriedades redundantes (M6/L1).
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração de código: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings` (0 warnings Rust e 0 warnings Slint), `cargo test --workspace --offline --locked` (**299 testes aprovados**, 0 falhas, 0 ignorados), `cargo deny check` e `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, avisos de versões duplicadas preservados), `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked`, `cargo build --offline --locked -p grade-ui-slint -p grade-connector-tracedraw --bin grade-ui-slint --bin grade-connector-tracedraw` e `git diff --check`.
- **Integração.** Integrado pelo [PR #34](https://github.com/leowonidascdr/grade/pull/34) em `main` no commit `1ddbbb9` (commit revisado `b831d0b`).
- **Limites mantidos.** Sem importação CSV/XLSX (`UI-05`), lista virtualizada de demanda (`UI-06`), tela de tamanhos/grupos/medidas (`UI-07`), seletor nativo de arquivos do SO ou homologação nativa em macOS (fora da matriz de CI por decisão de 15/12/2026).

## UI-05 — Assistente de Importação CSV/XLSX em 2 passos sobre amostra ao vivo

Em 26/12/2026, Linux x86_64, Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/ui-05-importacao-planilha`, diff local sobre `main` (`1ddbbb9`). Requisitos `IMP-01`, `IMP-02`, `IMP-03`, `PRJ-03`, `TAM-04`, `U07`, `G`, [Especificação UI §§4.2, 7.3, 8.1, Cartão 8.2 e Checklist 8.3](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt) e Emendas 1.1–1.5 (`IMP-04`/`D06` e `CAT-08` rigorosamente contidos). **Zero novas dependências externas** (`crates/grade-ui-slint/Cargo.toml` referencia apenas o crate interno `grade-xlsx`, 1 linha em `Cargo.lock`; `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked` confirma isolamento total frente a `tracedraw-*` e `grade-connector-tracedraw`); `grade-core`, `grade-store`, `grade-connector-ipc`, `deny.toml`, `docs/referencias/` e contrato IPC `0.3.0-phase3` 100% inalterados.

- **Sessão off-UI-thread, segurança de leitura e paridade com `grade-core`.** Criado `crates/grade-ui-slint/src/import_vm.rs` (`#![forbid(unsafe_code)]`, `WorkerImportSession` mantido exclusivamente na thread trabalhadora `grade-workspace-io` sem reter cópia duplicada da planilha em RAM nem clonar `Catalog` na thread de UI, projeção incremental de `import-sample-rows` via revisão monotônica `preview_rev`, atualização in-place via `set_row_data` para `import-sheets`, `import-columns` e `import-target-options` preservando foco de teclado e avaliação das células sobre `effective_text()` bruto antes da sanitização visual para 100% de paridade com `grade-core::Project::apply_import`). Em `workspace_port.rs` e `crates/grade-xlsx/src/lib.rs`, endurecida a leitura de CSV e XLSX contra TOCTOU, symlinks/reparse points e bloqueio por FIFO (`O_NOFOLLOW | O_NONBLOCK` + conferência `(dev, ino)` no Unix; `FILE_FLAG_OPEN_REPARSE_POINT` no Windows; limites CSV de `32 MiB`, `100.000` linhas e `256` colunas), propagado `DemandStatus::NeedsReview` para a demanda `TAM-04` e adicionada recuperação estruturada `ImportCommitFailure::refreshed_record_count` para `ExistingRecordsRequireDecision`. Em `workspace_vm.rs`, adicionada trava `committing` + geração atômica compartilhada `Arc<AtomicU64>` impedindo cancelamento silencioso durante commit SQLite, navegação automática para Etapa 1 *Demanda* ao confirmar importação vinda do banner `PRJ-03` e descarte limpo da sessão ao excluir projeto ativo.
- **Assistente em 2 passos (`ImportWizardDialog`) e demanda virtualizada (`TAM-04`).** Criado `crates/grade-ui-slint/ui/views/import_wizard_dialog.slint` (`clip: true`, zero `drop-shadow`, zero `backdrop-blur`, zero `Tokens.sim-*`, zero botões mudos): Passo 1 com leitura CSV/XLSX off-thread e abas roláveis (`IMP-01`); Passo 2 com cabeçalhos mapeáveis diretamente sobre amostra virtualizada (`<= 50` linhas), destaque monoespaçado `[zero mantido]` (`"07"`), destaque âmbar `▲ [Revisão]` em quantidades vazias/inválidas sem `1` silencioso (`IMP-02`/`IMP-03`), seletor de destino mutuamente exclusivo com o banner de confirmação `▲ [DESTINO OCUPADO]` (eliminando overflow vertical em `1280×720`), resumo de pré-conferência cobrindo 100% das linhas da aba ativa, divulgação progressiva *Acrescentar* vs. *Substituir* quando já existem registros e foco `Tab`/`Shift+Tab` estritamente aprisionado entre `Fechar` e o botão primário do rodapé com `Esc` em camadas. Em `ui/main.slint`, convertida a demanda `TAM-04` da Etapa 1 em `ListView` virtualizada com selo `▲ [Revisão]` para tamanhos não reconhecidos no grupo.
- **Revisão independente somente leitura (26/12/2026) e inspeção visual por software.** Revisor adversarial em contexto isolado contra o Checklist 8.3 e a especificação funcional/UI apontou 1 achado crítico, 5 altos, 6 médios e 3 baixos — **todos os 15 corrigidos** com testes de regressão: trava não destrutiva `committing` + `AtomicU64` + recuperação de `ExistingRecordsRequireDecision` (C1); atualização in-place + `import-focus-tick` preservando foco/Esc após desmontagens (A1); `StepPill` fora da tabulação garantindo foco aprisionado `header-close` ↔ `primary-footer-btn` (A2); `O_NOFOLLOW | O_NONBLOCK` + `(dev, ino)` + `FILE_FLAG_OPEN_REPARSE_POINT` em `grade-xlsx` e `read_validated_csv` (A3); contenção vertical/horizontal rigorosa em `1280×720` com picker/conflito mutuamente exclusivos e barra de abas rolável (A4/M5); `ListView` virtualizada de demanda `TAM-04` em `main.slint` (A5); avaliação bruta pré-sanitização + `needs_review` na demanda (M1); `blocked-clicked` explícito em todos os botões bloqueados (M2); eliminação de `Catalog::clone()` na thread UI, remoção da cópia em RAM em `WorkerImportSession`, limites CSV, limpeza em `ProjectDeleted` e reconstrução condicional de `sample-rows` (M3); navegação à Etapa 1 *Demanda* pós-importação via atalho `PRJ-03` (M4); cobertura integral de regressões (M6); `path_edited_via_callback` cursor-safe (B1); captura de `initial_row_count` antes de sondar abas (B2); e concordância singular/plural em PT-BR + `restore_window_focus` (B3). Adicionalmente, 6 quadros PNG `1280×720` renderizados por software (reproduzíveis via `GRADE_UI_SNAPSHOT_DIR=/tmp/ui05 cargo test --offline --locked -p grade-ui-slint --test software_render_parity`) foram inspecionados visualmente em Claro e Escuro, identificando e corrigindo o colapso horizontal da faixa `"Abas:"` no Passo 2 (com guarda de regressão de pixels em `software_render_parity.rs`) e o espaçamento vertical dos cartões do Passo 1.
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração de código com controle de disco (`CARGO_INCREMENTAL=0`, após limpeza de `33,5 GiB` de artefatos antigos): `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings` (0 warnings Rust e 0 warnings Slint), `cargo test --workspace --locked` (**311 testes aprovados** em 62 suítes, 0 falhas, 0 ignorados: **10/10** em `ui_05_import.rs`, **2/2** unitários em `import_vm.rs`, **1/1** em `software_render_parity.rs`, **8/8** em `ui_04_catalog.rs`, **10/10** em `ui_03_projects.rs`, **12/12** em `ui_02_editor.rs`, **8/8** em `ui_01_foundation.rs`, **12/12** em `grade-xlsx` e regressão completa dos demais crates), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`), `cargo deny --offline` nos 4 alvos homologados (`advisories ok, licenses ok, sources ok`), `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked` e `git diff --check`.
- **Integração.** O responsável testou e aprovou o `UI-05` em 26/12/2026, autorizando o commit `292cffe`, abertura do [PR #35](https://github.com/leowonidascdr/grade/pull/35) e integração em `main` no commit `ab7104b` (árvore confirmada idêntica por `git diff --exit-code 292cffe ab7104b`), com os cinco gates aprovados em Ubuntu 24.04 e Windows 2022 [no PR](https://github.com/leowonidascdr/grade/actions/runs/51982073911) e [pós-merge em main](https://github.com/leowonidascdr/grade/actions/runs/51984628827).
- **Limites mantidos.** Sem `IMP-04`/`D06` (reutilização por cliente, duplicados suspeitos ou desambiguação automática de homônimas), seletor nativo de arquivo do SO ou homologação nativa em macOS (fora da matriz de CI por decisão de 15/12/2026).

## UI-06 — Etapa 1 *Demanda*: `GVirtualTable`, lote `LIS-02`, variações `LIS-04` e `GDrawer` `TAM-04`/`PRJ-04`

Em 26/12/2026, Linux x86_64, Rust `1.100.1`, `cargo-deny 0.19.0`, branch `feat/ui-06-etapa-demanda`, diff local sobre `main` (`ab7104b`). Requisitos `PRJ-03`, `PRJ-04`, `CAT-01`, `CAT-04`, `LIS-01`–`LIS-04`, `TAM-04`, `U04`, `U05`, `U07`, `G`, [Especificação UI §§3.5, 4.2, 7.3, 8.1, Cartão 8.3 e Checklist 8.3](../especificacoes/Grade_Especificacao_Interface_UX_Slint.txt) e Emendas 1.1–1.5 (`IMP-04`/`D06` e `CAT-08` rigorosamente contidos). **Zero novas dependências** (`Cargo.toml`, `Cargo.lock`, `deny.toml`, `grade-core`, `grade-store`, `grade-xlsx`, `grade-connector-ipc`, `docs/referencias/` e contrato IPC `0.3.0-phase3` 100% inalterados; `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked` confirma isolamento total frente a `tracedraw-*` e `grade-connector-tracedraw`).

- **Domínio projetado e persistência off-UI-thread (`§7.3`).** Criado `crates/grade-ui-slint/src/demand_vm.rs` (`#![forbid(unsafe_code)]`) com `DemandUiState`, projeção `O(N)` de pendências via `ProjectSummary` (eliminando varredura `O(N²)` em 500+ linhas), `VecModel` persistente mutado in-place (preservando delegates montados e foco de teclado), cálculo determinístico de deslocamentos `Y` para rolagem programática `[Ir para linha]`, truncamento seguro de rótulos de bucket, sanitização Bidi/controle em rascunhos de quantidade inválida e projeção atualizada da demanda `TAM-04` em `GDrawer`. Estendidos `workspace_port.rs` (14 novos métodos no trait `WorkspacePersistencePort` com defaults compatíveis e implementação `SqliteWorkspacePort::mutate_project` preservando `ApprovalBook` em `save_project` e atualizando `garment_usage_counts` no catálogo) e `workspace_vm.rs` (comandos/eventos off-thread em `grade-workspace-io` com `catch_unwind`, guarda contra eventos obsoletos via `project_gen`/`modal_gen`/`in_flight`, passagem de `OpenedProjectBundle` por valor sem clones por tecla e sincronização in-place do cartão ativo em `ProjectsView`).
- **Primitiva `GVirtualTable`, `DemandView`, modais e `GDrawer`.** Criados `ui/primitives/g_virtual_table.slint` (memória constante em `ListView`, guarda `bound-record-id` contra reciclagem de delegates, `apply-pending-focus()` + `apply-scroll()` em `init` e ticks, barra horizontal rolável de variações `LIS-04`, edição inline com `Nº (txt)` monoespaçado preservando `"07"`, validação inline de `Qtd > 0` sem `1` silencioso, `Enter` na última célula da última linha adicionando linha herdando vestimenta e `Retirar do projeto` neutro), `ui/views/demand_view.slint` (estados progressivos, contagens separadas de registros vs. unidades, selo vivo `PRJ-03`, cartão retrátil `LIS-02` sem adivinhação automática e seletor contextual de célula com abertura imediata de tamanhos válidos ao trocar grupo e ação *"Cadastrar \"Dry\" e associar"*), `ui/views/demand_dialogs.slint` (`AddProjectGarmentDialog` reutilizando `GTreeSearchSelect` + cadastro contextual `CAT-04` acessível por teclado + modo bucket `LIS-02`, `AddVariationDialog` e `DemandConfirmDialog` neutro para `LIS-03` com zero pixels vermelhos destrutivos, todos com rodapé fixo, foco seguro, `Tab`/`Shift+Tab`/`Backtab` aprisionados, `Esc` em camadas e zero botões mudos) e atualizado `ui/primitives/g_drawer.slint` (`RESUMO DE DEMANDA (TAM-04)` + `LINHAS EM REVISÃO (PRJ-04)` com salto `[Ir para linha]` / `[Ir para associação]`) e `ui/main.slint` (`any-modal-open`, `capture-key-pressed` para `Alt+N` e `Esc` em camadas).
- **TDD Red → Green, inspeção visual por software e revisão independente somente leitura (26/12/2026).** A suíte [ui_06_demand.rs](../../crates/grade-ui-slint/tests/ui_06_demand.rs) falhou no Red (`E0407`/`E0432`/`E0599`) antes da implementação e passou em verde com **11/11** testes (incluindo `U04`, `U05`, `U07`, `G`, `PRJ-03`/`04`, `CAT-04`, benchmark/scroll com 500 linhas virtuais off-UI-thread e 3 suítes dedicadas de regressão). Revisor adversarial independente em contexto isolado contra o Checklist 8.3 reportou 3 achados críticos, 9 altos, 6 médios e 4 baixos — **todos os 22 corrigidos** (mais 4 ajustes da inspeção visual de 6 quadros PNG `1280×720` em Claro/Escuro, reproduzíveis via `GRADE_UI_SNAPSHOT_DIR=/tmp/ui06 cargo test --offline --locked -p grade-ui-slint --test software_render_parity`): rodapé fixo + `ScrollView` + colapso mútuo árvore/`CAT-04` em `AddProjectGarmentDialog` (C1); `VecModel` persistente + `bound-record-id` + `apply-pending-focus`/`apply-scroll` em `init` (C2); `Tab+Shift` + `Backtab` + `close-btn` sempre ativo nos 3 modais (C3); guarda `project_gen`/`modal_gen`/`in_flight` e validação pré-incremento de `demand-busy` (A4–A6); indexação `O(N)` de `summary.pending_records` eliminando `O(N²)` (A7); explicações de botões `blocked` renderizadas dentro dos modais (A8/M14); `FocusScope` + anel `2px` em `create-sections` e `Esc` em camadas restaurando seleção anterior (A9); recuperação de foco após picker/bucket/colapso (A10); contenção `1280×720` em `DemandConfirmDialog` e `DemandView` com `LIS-02` + `cell-picker` + `GDrawer` simultâneos (A11); regressões completas de teclado/corrida/sincronização (A12); bloqueio de `Enter` em quantidade importada vazia + `Alt+N` em `capture-key-pressed` + `last_active_garment_id` (M13); sanitização Bidi em `invalid_qty_drafts`, preservação de `demand-error` e resync no blur (M15); sincronização in-place do cartão em `ProjectsView` e de `TAM-04` no `GDrawer` após renomeação no catálogo (M16); elipse/truncamento horizontal e altura de `AddVariationDialog` (M17); sufixo `(+N outra(s))` em linhas multi-pendência no `GDrawer` (M18); comparação `a.image == b.image`, validação de rótulo do bucket em `reconcile_with_project`, uso de `is-unresolved-bucket` / prefixo `●` e passagem de `OpenedProjectBundle` por valor (B19–B22); além da correção visual do `ScrollView` da barra de chips de variações (`Sem variação` + `Raglan ×`), badge compacto em `DemandConfirmDialog` e remoção de triângulo duplicado em `[LIS-02]`.
- **Gates finais locais (versão final, sem commit).** Executados após a última alteração de código (`CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0`): `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings` (0 warnings Rust e 0 warnings Slint), `cargo test --workspace --offline --locked` (**322 testes aprovados** em 63 suítes, 0 falhas, 0 ignorados: **11/11** em `ui_06_demand.rs`, **10/10** em `ui_05_import.rs`, **8/8** em `ui_04_catalog.rs`, **10/10** em `ui_03_projects.rs`, **12/12** em `ui_02_editor.rs`, **8/8** em `ui_01_foundation.rs`, **2/2** unitários em `import_vm.rs`, **1/1** em `software_render_parity.rs` e regressão completa dos demais crates), `cargo deny --offline check` (`advisories ok, bans ok, licenses ok, sources ok`, inclusive nos 4 alvos homologados), `cargo tree -p grade-ui-slint --edges normal --depth 2 --locked` e `git diff --check`.
- **Limites e pendências.** Sem tela de tamanhos/grupos/medidas (`UI-07`), etapas técnicas 2–4 (`UI-08`–`UI-14`), `IMP-04`/`D06`, seletor nativo de arquivo do SO ou homologação nativa em macOS (fora da matriz de CI por decisão de 15/12/2026). Pendentes: revisão visual e de diff humana, autorização de commit/push, abertura de PR e aprovação da CI remota em Ubuntu 24.04 e Windows 2022.
