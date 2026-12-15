# ADR-0001 — Ambientes de verificação do workspace

- Estado — proposta, aguardando revisão do responsável
- Data — 2026-12-07
- Tarefa — ENG-001

## Contexto

A fundação precisa de uma verificação reproduzível no computador local e em CI nos ambientes adotados. As diretrizes recomendam GitHub Actions em repositório privado. A disponibilidade do remoto e do plano ainda precisa ser confirmada.

## Alternativas

- GitHub Actions com runners hospedados, sujeito à aprovação do provedor, do destino e da matriz.
- CI equivalente ou runners próprios, caso haja limitação de plano ou ambiente.
- Um verificador implementado em Rust seria portátil, mas adicionaria um componente ao workspace para orquestrar cinco comandos.

## Proposta

Fixar Rust 1.100.1 e cargo-deny 0.19.0. Usar um script POSIX único para as verificações locais e em CI, com o shell disponível no Git for Windows. Manter o workflow de GitHub Actions pronto para avaliação, com Linux x64 e Windows x64, com checkout fixado por SHA. Em 15 de dezembro de 2026, o responsável retirou também o macOS Intel da CI por indisponibilidade recorrente de runners. Apple Silicon já estava fora da matriz.

A política inicial de dependências externas permite MIT, Apache 2.0 e BSD de duas e três cláusulas. Revisões futuras precisam avaliar dependências diretas e transitivas e os termos específicos de Slint e dos SDKs antes de adotá-los. A política proíbe as dependências WebView identificadas na configuração e origens Git/registries desconhecidas.

## Consequências e riscos

A disponibilidade de cada imagem depende do plano e do provedor. Os runners cobrem verificações de engenharia. A homologação das versões mínimas e do editor requer ambientes representativos. Antes de liberar para macOS, executar os gates e cenários aplicáveis em Intel e Apple Silicon nativos e registrar as evidências. O comando de análise de advisories precisa de acesso à base RustSec. Se o provedor mudar, o script pode ser reutilizado e o workflow substituído mediante revisão.

## Critérios de verificação

Executar `sh scripts/verify.sh` com as versões fixadas, demonstrar código de saída em cenário inválido e verificar os dois jobs da matriz em PR e em `main`. Confirmar a proteção de `main` no remoto privado após autorização.

## Referências

- [Diretrizes de engenharia §9 e roteiro §§7–8](../especificacoes/MANIFESTO.md)
- [Rust 1.100.1](https://blog.rust-lang.org/2026/11/27/Rust-1.100.1/)
- [Configuração do cargo-deny 0.19.0](https://github.com/EmbarkStudios/cargo-deny/blob/0.19.0/deny.template.toml)
- [Runners privados](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#standard-github-hosted-runners-for-private-repositories)
- [Checkout v6.0.2](https://github.com/actions/checkout/releases/tag/v6.0.2)
