# Grade

Automatizador desktop para gradeamento e personalização de vestimentas em editores vetoriais. O projeto está na fundação (ENG-001). A biblioteca inicial contém apenas a validação de uma quantidade inteira positiva de LIS-01.

## Preparar o ambiente

- Instale Git e [rustup](https://rustup.rs/). No Windows, use o shell fornecido pelo Git for Windows para a verificação e tenha o linker MSVC e o Windows SDK via Visual Studio Build Tools com desenvolvimento para desktop em C++.
- Em Ubuntu 24.04 e derivados, tenha o compilador C e linker do pacote `build-essential`. No macOS, instale as Command Line Tools com `xcode-select --install`.
- Na raiz, instale as versões fixadas. O Cargo usa a seleção de [rust-toolchain.toml](rust-toolchain.toml).

```sh
rustup toolchain install 1.100.1 --profile minimal --component rustfmt,clippy
cargo install cargo-deny --version 0.19.0 --locked
```

A instalação e a atualização da base RustSec requerem acesso de rede. O workspace mínimo não tem dependências externas de produto. Os ambientes realmente utilizados estão em [AMBIENTE.md](docs/engenharia/AMBIENTE.md).

## Compilar, testar e verificar

O `Cargo.lock` faz parte do workspace e deve acompanhar as alterações de dependências. Execute os comandos na raiz.

```sh
cargo build --workspace --locked
cargo test --workspace --locked
sh scripts/verify.sh
```

O último comando é a entrada comum local e da CI. Se um gate falhar, corrija a causa indicada e execute a sequência novamente. Veja os comandos, resultados e itens pendentes em [VERIFICACAO.md](docs/engenharia/VERIFICACAO.md).

## Trabalhar em uma tarefa

Leia [AGENTS.md](AGENTS.md), as [referências](docs/especificacoes/MANIFESTO.md), o [estado](docs/engenharia/ESTADO.md), o [backlog](docs/engenharia/BACKLOG.md) e as [ADRs](docs/adr/README.md) pertinentes. Confira `git status --short --branch`. Após o aceite da fundação, escolha um cartão Pronto e abra uma branch a partir de `main` atualizada, por exemplo `git switch -c feat/ENG-012-exemplo main`.

Após verificar o diff e executar os gates, apresente a alteração para revisão com o ID, os critérios e as evidências. Quando o remoto privado estiver aprovado, use a branch e o modelo de PR segundo o [fluxo](docs/engenharia/FLUXO.md).

A prova com CorelDRAW exige uma instalação licenciada, sessão gráfica, versão de editor registrada e arte descartável. Testes no editor e nos arquivos exportados são necessários para aceitar operações gráficas reais.
