# Ambiente da ENG-001

| Item | Observado |
|---|---|
| Raiz | `/home/leonidas/Projetos/autodraw/Grade` |
| Sistema, arquitetura | Linux Mint 22.3 (base Ubuntu 24.04), x86_64 |
| Espaço disponível na inspeção | 812 GiB (saída de `df -h .`) |
| Git | 2.43.0 |
| Compilador C e linker | GCC 13.3.0 e GNU ld 2.42. Um programa C mínimo foi compilado, linkado e executado com retorno 0. |
| Rust | rustup 1.29.3, Rust e Cargo 1.100.1, rustfmt 1.11.0-stable e Clippy 0.1.100 em `x86_64-unknown-linux-gnu`. A instalação estável existente foi usada para as verificações locais. |
| cargo-deny | 0.19.0. O responsável executou o verificador no seu terminal com aprovação dos quatro checks, incluindo advisories da base RustSec. O terminal da sessão assistida havia falhado ao resolver `github.com`. |
| Plataformas da CI proposta | Ubuntu 24.04 x64, Windows Server 2022 x64 e macOS 15 Intel. A homologação em macOS ARM nativo está pendente. |

A verificação do pin usou um diretório temporário de rustup com a instalação existente de 1.100.1, sem alterar a instalação do usuário. Para preparar a instalação usual, execute `rustup toolchain install 1.100.1 --profile minimal --component rustfmt,clippy` e `cargo install cargo-deny --version 0.19.0 --locked`. Na raiz do projeto, `sh scripts/verify.sh` executa os gates locais. Os componentes de CI e a homologação das demais plataformas aguardam validação.

A matriz de homologação do produto inclui Ubuntu 24.04 LTS, Windows 10 22H2, Windows 10 Enterprise LTSC 2021 e Windows 11 em x86-64, e macOS 14 ou superior em Intel e Apple Silicon. Hardware oficial a partir de 8 GB de RAM, com GPU integrada e CPUs de referência do [registro tecnológico §2](../especificacoes/MANIFESTO.md). 4 GB é experimental. Para homologar um conector, registre hardware, SO, commit, versão do editor licenciado, fixture descartável e resultado no editor e nos arquivos.
