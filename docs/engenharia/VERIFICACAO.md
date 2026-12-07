# Evidências da ENG-001

Sessão local de 7 de dezembro de 2026 em Linux Mint 22.3 x86_64. Consulte [ambiente](AMBIENTE.md), [tarefa](BACKLOG.md) e [referências vigentes](../especificacoes/MANIFESTO.md).

## Comandos e resultados

| Verificação | Evidência |
|---|---|
| Cópias e manifesto | As quatro cópias foram comparadas byte a byte com as fontes. SHA-256 calculado para cada original. Os bytes das quatro cópias no índice Git também coincidem. |
| Transcrições | Extração a partir de `content.xml`, conferida por segunda leitura do ODT com comparação do conteúdo textual em ordem e conferência de células e links. Especificação: 367 títulos/parágrafos. Decisões: 318 títulos/parágrafos, 84 linhas de tabela, 180 células, 28 links. Diretrizes: 333 títulos/parágrafos, 45 linhas de tabela, 90 células, 13 links. |
| Linker local | `cc -x c -o … -` com um `main` mínimo. Binário compilado e executado com retorno 0. |
| Configuração | TOML e YAML analisados localmente. Conferidos matriz, gatilhos, permissão de leitura, SHA do checkout, componentes da toolchain e uso do mesmo verificador na CI. O Cargo resolveu o workspace com o lockfile. A execução da CI está pendente. |
| Links locais | 58 destinos de links em Markdown resolvidos no workspace. |
| Sintaxe do verificador | `sh -n scripts/verify.sh` retornou 0. |
| Falta de ferramenta | Na primeira sessão, o verificador retornou 127 com Cargo ausente. Na retomada, retornou 101 no quinto gate porque o cargo-deny está ausente. |
| Propagação de falha | Em diretório temporário e com `PATH` isolado para a prova, um substituto de Cargo retornou 0 para `fmt` e 42 para `check`. O verificador retornou 42 e nenhum gate seguinte foi invocado. O substituto serviu exclusivamente para testar a orquestração do shell. |
| Lockfile | `cargo generate-lockfile --offline` gerou o lockfile com Cargo 1.100.1. `cargo metadata --offline --locked --format-version 1 --no-deps` e `cargo build --workspace --locked` passaram. |
| Git | `git status --short --branch` confirma `main` sem commits. `git remote -v` sem entradas. `git var GIT_AUTHOR_IDENT` falha por identidade ausente. `git check-ignore` confirmou exclusão de saídas, banco, credenciais e ambiente de teste, e inclusão potencial de Cargo.lock, manifesto e testes. Os 32 arquivos da fundação, incluindo o lockfile, estão no índice. `git diff --cached --check` e `git diff --exit-code` retornaram 0. |

## Rastrear e reproduzir o teste de LIS-01

Na [especificação](../especificacoes/Grade_Especificacao_Funcional.txt), busque `LIS-01   Criar e editar linhas por vestimenta`. A regra exige quantidade inteira e positiva. O [cartão ENG-001](BACKLOG.md) liga essa condição aos [testes](../../crates/grade-core/tests/quantity.rs) e à [função](../../crates/grade-core/src/lib.rs). A implementação interpreta um campo recebido como inteiro positivo representável por `NonZeroU64`. A capacidade do tipo é um limite de representação. O incremento cobre apenas essa condição e não fixa limites de negócio, normalização de planilha nem valor padrão.

| Etapa | Executado e observado |
|---|---|
| Red | Em cópia descartável com lockfile, `cargo test --workspace --test quantity --locked` retornou 101 e E0432 por `grade_core::parse_quantity` ausente. |
| Green | Após restaurar a função na mesma cópia, o mesmo comando passou com 3 testes, 0 falhas. |
| Refactor | A conversão padrão já representa a regra em uma chamada. Mantida após revisão, com teste e Clippy aprovados na árvore de entrega. |

Para reproduzir, mantenha os testes e o lockfile em uma cópia descartável do workspace. Deixe `lib.rs` apenas com `#![forbid(unsafe_code)]` e execute `cargo test --workspace --test quantity --locked`. Restaure a função e repita o teste.

## Gates executados na retomada

O verificador foi executado com Cargo/Rust 1.100.1, selecionado pelo pin do projeto em um diretório temporário de rustup que aponta para a instalação estável existente.

| Gate | Resultado |
|---|---|
| `cargo fmt --all -- --check` | Passou. |
| `cargo check --workspace --all-targets --locked` | Passou. |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passou com warnings tratados como erros. |
| `cargo test --workspace --locked` | Passou. 3 testes de comportamento, 0 falhas. |
| `cargo deny check` | Bloqueado. Cargo retornou 101 por subcomando ausente. A tentativa de `cargo +stable install cargo-deny --version 0.19.0 --locked`, em diretório temporário, falhou ao resolver `index.crates.io`. A base RustSec ainda precisa ser consultada. |
| CI para PR e main | Pendente de repositório privado autorizado e execução. Todos os runners são propostas de execução. |
| Homologação de editor, SO e desempenho | Pendente dos incrementos correspondentes e dos ambientes reais. Consulte a matriz e roteiro manual em [AMBIENTE.md](AMBIENTE.md). |

## Checklist do roteiro, seção 10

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
| Gates locais aprovados | Parcial. Formatação, compilação, Clippy e testes passaram. Gate cargo-deny bloqueado. |
| Git, arquivos relevantes, ignore, histórico e conferência de dados | Parcial. Main local criada, ignore exercitado e árvore revisada. Commit pendente de identidade local. |
| Modelos de tarefa, defeito, PR e ADR | OK. Modelos em `.github` e `docs/adr`. |
| CI versionada e coerente com verificação local | Parcial. Workflow usa o verificador comum e aguarda histórico e CI real. |
| Privacidade do remoto, CI executada e proteção de main | Bloqueado. Provedor, destino privado, autorização e disponibilidade de acesso pendentes. |
| Ambientes, plataformas e verificações não cobertos identificados | OK. [AMBIENTE.md](AMBIENTE.md) e tabela de gates. |
| Nenhuma D01–D10 fechada | OK. Pendências preservadas e referenciadas em [ESTADO.md](ESTADO.md). |
| Nenhuma funcionalidade demonstrativa declarada real | OK. Entrega restrita à fundação e à regra inicial. |
| Relatório recebido e aprovação humana | Pendente. [ESTADO.md](ESTADO.md) e este relatório preparados para revisão. |
