# Manifesto de referências vigentes

Os três documentos originais 1.0 e o roteiro 1.0 formam a linha de base histórica desta fundação e permanecem preservados sem modificação em `docs/referencias/`. Em **11 de dezembro de 2026**, a Deliberação Oficial sobre a [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md) autorizou emendas formais nos três documentos textuais vigentes (`Revisão 1.1` / `Versão 1.1`) em `docs/especificacoes/`. Nos pontos não emendados, as revisões textuais reproduzem fielmente os originais 1.0; nos pontos expressamente emendados abaixo, prevalecem as revisões textuais vigentes aprovadas pelo responsável até eventual reexportação dos arquivos `.odt`.

| Original preservado (linha de base 1.0) | Título | Revisão vigente em texto | Data da revisão | Texto UTF-8 vigente | SHA-256 do original 1.0 preservado |
|---|---|---|---|---|---|
| [Grade_Especificacao_Funcional.odt](../referencias/Grade_Especificacao_Funcional.odt) | Grade — Especificação funcional de interação | Revisão 1.5 (emendas de 11, 15 e 19/12/2026) | 2026-12-19 | [Texto vigente](Grade_Especificacao_Funcional.txt) | `7e74d0e19463897bcdf57a8b832f73c7dbffbce45dd59b8be13cda4027ce6b33` |
| [decisoes_tecnologicas_e_licenciamento.odt](../referencias/decisoes_tecnologicas_e_licenciamento.odt) | Decisões tecnológicas e de licenciamento | Versão 1.1 (base 1.0 + emenda 2026-12-11) | 2026-12-11 | [Texto vigente](decisoes_tecnologicas_e_licenciamento.txt) | `858a95f9a533ec25cffb456e5708dedd7ba54d46be3423eec7b21b35fdaa6284` |
| [Grade_Diretrizes_Engenharia_de_Software.odt](../referencias/Grade_Diretrizes_Engenharia_de_Software.odt) | Diretrizes de engenharia de software | Versão 1.1 (base 1.0 + emenda 2026-12-11) | 2026-12-11 | [Texto vigente](Grade_Diretrizes_Engenharia_de_Software.txt) | `f155b9915fd62b81d1d73d8424310e9b30157059fc2e33791c2ad22fba823257` |
| [Grade_Roteiro_de_Inicializacao_e_Operacao.txt](../referencias/Grade_Roteiro_de_Inicializacao_e_Operacao.txt) | Grade — Roteiro de inicialização e operação do projeto com IA | Versão 1.0 | 2026-12-07 | [Texto original](../referencias/Grade_Roteiro_de_Inicializacao_e_Operacao.txt) | `4d6dc416778624c3317127534c0677b4b316ee502a51b7fdab96c48bd23a50b2` |
| [Grade_Especificacao_Interface_UX_Slint_v1.0.odt](../referencias/Grade_Especificacao_Interface_UX_Slint_v1.0.odt) | Grade — Especificação de Interface, UX e Design System (Slint) | Versão 1.0 (harmonizada com Emendas 1.1–1.5 em 2026-12-20) | 2026-12-20 | [Texto vigente](Grade_Especificacao_Interface_UX_Slint.txt) | `d58613c1b66e4707bcd6179a88de19b7d744cfa5fbfd5039957f5e9b155eb746` |

## Deliberação de interface Slint e harmonização (2026-12-20)

Em **20 de dezembro de 2026**, o responsável incorporou o quarto documento de referência ([Grade_Especificacao_Interface_UX_Slint_v1.0.odt](../referencias/Grade_Especificacao_Interface_UX_Slint_v1.0.odt)), determinou o descarte completo da interface web temporária de laboratório e confirmou que a construção da interface desktop em Slint segue um cartão por vez na ordem oficial (`UI-01` a `UI-16`), preservando integralmente todas as decisões já aprovadas no decorrer do desenvolvimento:

- **Hierarquia preservada:** prevalecem sobre exemplos do texto-base 1.0 da especificação de UI a ordem oficial de editores (`1. TraceDraw`, `2. CorelDRAW`, `3. Adobe Illustrator`, Emenda 1.1 / [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md)), a dispensa definitiva de grupos legados (`CAT-08`, 15/12/2026), a persistência local aprovada e integrada (`D01`, [ADR-0003](../adr/0003-persistencia-local-d01.md) / Emenda 1.5), as tolerâncias geométricas homologadas sem rotação (`D03`, Emenda 1.4) e as diretrizes de texto e fidelidade (`D05`, Emenda 1.2).
- **Stack visual e verificação (`UI-01`):** novo crate `crates/grade-ui-slint` ao lado dos crates existentes (`grade-core`, `grade-store`, `grade-batch-store`, `grade-batch-runner`, `grade-xlsx`, `grade-connector-ipc`, `grade-connector-tracedraw`) sem renomear o núcleo; renderização GPU nativa em Rust (`renderer-femtovg`) com fallback por CPU (`renderer-software`) sob `backend-winit`; exceções fixadas por pacote/versão em `deny.toml` para `LicenseRef-Slint-Royalty-free-2.0` (com atribuição obrigatória via `AboutSlint`), transitivas permissivas revisadas e os advisories `unmaintained` sem CVE nem `unsound` das transitivas do Slint, com revisão obrigatória a cada atualização do Slint e antes da liberação comercial.

## Emenda funcional 1.5 (2026-12-19)

O responsável aprovou as diretrizes definitivas de persistência local de `D01` ([ADR-0003](../adr/0003-persistencia-local-d01.md)): separação entre banco SQLite global (configurações, catálogo compartilhado, biblioteca de modelos e índice de projetos) e banco SQLite individual por projeto ancorado em identidade interna estável com renomeação livre do nome exibido (`PRJ-01`); retenção integral de todas as revisões anteriores de modelos (`MOD-01`), com exclusão manual permitida somente quando nenhum projeto depender da revisão; artes originais guardadas apenas por referência de caminho e assinatura de integridade do conteúdo; verificação rigorosa por conteúdo ao reapontar arquivo movido ou ausente (`MOD-04`), bloqueando troca silenciosa quando o arquivo apontado divergir do original vinculado; e versionamento de esquema com backup consistente automático antes de migrações. Os originais 1.0 em `docs/referencias/` permanecem inalterados.

## Emenda funcional 1.4 (2026-12-15)

O responsável homologou as tolerâncias geométricas finais de D03 para alvos sem rotação com base no ensaio em 40 moldes reais: ±0,01 mm nas dimensões vetoriais (molde, arte-base e elementos protegidos), ±0,05 mm por eixo em posicionamento, alinhamento e referência de sangria, nenhuma insuficiência real de cobertura permitida (mesmo com desvio de posição dentro do limite) e até 1 pixel por borda na prévia rasterizada (sem flexibilizar a geometria vetorial). A [especificação funcional](Grade_Especificacao_Funcional.txt) registra a homologação em COB-02, ARE-02, ELE-02, aceites C–E e D03. Rotação permanece adiada; impressão física, equivalência entre editores e licenciamento comercial seguem fora deste recorte. Os originais 1.0 em `docs/referencias/` permanecem inalterados.

## Emenda funcional 1.3 (2026-12-15)

O responsável aprovou a parte de D03 demonstrada nas prévias do TraceDraw com 40 contornos reais. A especificação registra a referência física em COB-02 e os efeitos de sangria e recorte nos aceites C e D. Rotação e tolerâncias finais continuam em aberto.

## Emenda funcional 1.2 (2026-12-15)

O responsável aprovou as sete diretrizes de D05 sobre texto e fidelidade. A [especificação funcional](Grade_Especificacao_Funcional.txt) registra a decisão em ELE-03–04, PLG-02 e nos aceites H e L. A homologação das tolerâncias entre editores segue pendente. Os outros documentos e os originais permanecem inalterados.

## Emendas formalizadas na revisão 1.1 (2026-12-11)

Autorizadas pela Deliberação Oficial do responsável sobre a [ADR-0002 v2](../adr/0002-integracao-producao-tracedraw.md), sem encerrar `D01–D10`:

- **Especificação funcional (1.1):** ordem oficial de prioridade de implementação dos editores (`1. TraceDraw`, `2. CorelDRAW`, `3. Adobe Illustrator`) e equivalência de experiência/regras em `PLG-01` e `D10`.
- **Decisões tecnológicas e de licenciamento (1.1):** ordem oficial dos editores (`§1`, `§12`); ratificação da independência arquitetural e autorização de integração do conector TraceDraw às bibliotecas oficiais de sua engine sem dependências de editor no `grade-core` (`§4`); telemetria separada de RAM entre automatizador e motores dos editores com medição consolidada e alerta de 500 MiB, além da regra estrita de encerramento forçado apenas em último recurso para worker headless com reconciliação (`§§3.1 e 3.3`); reforço explícito da autorização comercial independente em duas camadas para todos os conectores (`§10.4`).
- **Diretrizes de engenharia de software (1.1):** alinhamento da ordem oficial de editores nos testes ponta a ponta (`§7`), homologação real (`§9.2`) e organização dos marcos (`§13`), e alinhamento da telemetria de RAM (`§11`).

Os textos ODT 1.0 originais foram originalmente extraídos de `content.xml`, preservando a sequência de títulos, parágrafos, listas, células e links. O roteiro já é texto UTF-8 e permanece inalterado.

## Localizar regras e decisões

- Na especificação funcional, use “Guia de consulta” para as famílias de IDs, “Aceite da lista e do catálogo” para U01–U07, “Aceite do produto integrado” para A–O e “Decisões que exigem revisão humana” para D01–D10.
- Na especificação de interface Slint, use §§1–3 para UX, Shell global e Design System (`tokens.slint`), §§4–6 para telas dos Marcos 2 a 5, §7 para a fronteira hexagonal Slint ↔ Rust e §8 para a ordem dos cartões `UI-01`–`UI-16` e o checklist de revisão.
- No registro tecnológico, consulte §§1–8 para tecnologias, plataformas e metas, §§9–11 para dependências e autorizações e §12 para os detalhes pendentes.
- Nas diretrizes, consulte §§3–4 para fluxo e implementação, §§7–10 para testes, Git, CI e segurança, §12 para aceite e §13 para a ordem proposta dos marcos.
