# Estado do Grade

- Raiz — `/home/leonidas/Projetos/autodraw/Grade`
- Marco 0, tarefa [ENG-001](BACKLOG.md), em desenvolvimento. Rust 1.100.1, `Cargo.lock`, Red/Green e quatro gates locais verificados. O cargo-deny aprovou licenças, origens e dependências proibidas. O gate integral aguarda a consulta à base RustSec.
- Git — `main` local. Esta preparação constitui o commit inicial. Use `git rev-list --max-parents=0 main` para identificar o commit. A verificação local permanece parcial. Remoto privado e CI aguardam confirmação.
- Implementação atual — Cargo Workspace mínimo e teste da condição de quantidade de LIS-01. Consulte os [testes da regra](../../crates/grade-core/tests/quantity.rs) e a [implementação](../../crates/grade-core/src/lib.rs).

Os [originais, transcrições e hashes](../especificacoes/MANIFESTO.md) estão na árvore. O [README](../../README.md) apresenta como preparar e operar o workspace. As [evidências e pendências](VERIFICACAO.md) registram o que foi possível conferir.

## Retomada

1. Em terminal com acesso a `github.com`, executar `sh scripts/verify.sh` e registrar o resultado do gate integral do cargo-deny. Com Rust 1.100.1 instalado apenas sob o canal `stable`, confirme a versão com `rustc +stable --version` e use `RUSTUP_TOOLCHAIN=stable sh scripts/verify.sh` nessa sessão, ou instale a versão exata conforme o README.
2. Confirmar o destino privado e autorizar ações remotas antes de vincular, executar CI e verificar proteção de `main`.
3. Submeter a fundação à revisão e ao aceite do responsável. Somente depois, considerar ENG-002, com PLG-01/02, MOD-03/04, D07/D02/D03 e a seção 13 das diretrizes.

## Decisões em aberto

D01–D10 continuam abertas na [especificação funcional](../especificacoes/Grade_Especificacao_Funcional.txt), seção “Decisões que exigem revisão humana”. A arquitetura detalhada, enquadramento IPC, esquema e durabilidade, configuração de renderização/desempenho, servidor/pagamentos, autorização e cadeia de atualização seguem as pendências do [registro tecnológico §12](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt). O provedor e a matriz para CI constam como proposta na [ADR-0001](../adr/0001-ambiente-de-verificacao.md).
