# Backlog oficial local

A fila segue a redução de risco das [Diretrizes de engenharia §13](../especificacoes/MANIFESTO.md). Os cartões de marco serão detalhados em incrementos pequenos quando cumprirem a [Definition of Ready](FLUXO.md).

## ENG-001 — Fundação

- Tipo — engenharia. Prioridade — marco 0.
- Estado — Em desenvolvimento. Quatro gates Rust aprovados, além dos checks de licenças, origens e dependências proibidas. Advisories, CI remota e revisão pendentes.
- Vínculos — roteiro §§2–11, diretrizes §§7–9 e §13, LIS-01 (quantidade positiva), [ADR-0001 proposta](../adr/0001-ambiente-de-verificacao.md).
- Escopo — referências fiéis, Git, documentação operacional, Cargo Workspace, regra mínima com teste, verificação local e CI.
- Fora do escopo — interface, importação, banco, licenciamento, conectores, empacotamento e decisões D01–D10.
- Dependências — Rust, componentes e cargo-deny disponíveis, identidade Git do responsável e, para o aceite remoto, provedor e repositório privado autorizados.
- Dado o workspace em ambiente preparado, quando rodar o verificador, então seus cinco gates devem passar. Dado um gate com falha, quando rodar o mesmo comando, então o processo deve propagar o erro. Dado um campo com quantidade inteira positiva, a validação devolve o valor. Zero e dados inválidos geram erro.
- Verificação — [checklist do roteiro §10 e evidências](VERIFICACAO.md), incluindo Red/Green, CI no commit e revisão humana.
- Risco e reversão — manter toda a preparação dentro da pasta nova. Caso necessário, isolar o diretório da fundação ou reverter o commit inicial sob revisão, preservando as referências de origem.

## Marcos seguintes

As prioridades refletem a ordem dos marcos. Apenas a fundação está em execução. As ADRs específicas futuras serão abertas quando houver decisão correspondente.

| ID e tipo | Vínculos e dependências | Escopo e limite |
|---|---|---|
| ENG-002 — investigação, marco 1 | PLG-01/02, MOD-03/04, D07/D02/D03. Aprovação da fundação e ambiente CorelDRAW licenciado. | Provar capacidades, identificação e uma operação real em cópia. Produção comercial e contrato definitivo ficam fora da prova. |
| ENG-003 — funcionalidade, marco 2 | PRJ/CAT/LIS/IMP/TAM/MED, U01–U07 e G, D01/D06 para os recortes dependentes. | Domínio, dados, catálogo, lista, medidas e importação em fatias. Integração gráfica fora do marco. |
| ENG-004 — funcionalidade, marco 3 | GEO/COB/ARE/ELE/VAL, A, C–F, H, M–O, decisões pertinentes D02–D05, editor homologável. | Moldes prontos, referências, zonas, personalização, prévia e pré-voo. Graduação avançada fica em expansão. |
| ENG-005 — funcionalidade, marco 4 | SAI/LOT/REC, I–K, D08/D09 e contrato de saída. | Fila, lotes, falhas, checkpoint e recuperação. Publicação fica fora do marco. |
| ENG-006 — segurança e distribuição, marco 5 | Registro tecnológico §§2–3 e 8–11, cadeia de licenciamento, plataformas e versões homologáveis. | Homologar autorização, assinatura, instaladores, atualização e desempenho. Expansão de editores fica fora do marco. |

| ID | Aceite proposto, caso negativo e teste | Risco e reversão |
|---|---|---|
| ENG-002 | Dada arte descartável, quando a operação em cópia concluir, verificar efeito no editor e preservação do mestre. Capacidade indisponível bloqueia a operação. Registrar versões e evidência manual. | Risco de alterar origem. Usar cópia isolada e descartar artefatos ao final. |
| ENG-003 | Dadas fixtures sintéticas, quando editar ou importar, conferir os estados e contagens de U01–U07 e G. Cancelamento preserva o estado anterior e ambiguidades exigem revisão. Cobrir domínio e persistência. | Risco de perda na migração. Verificar backup e restauração antes de adotar formato. |
| ENG-004 | Dado projeto sintético e editor disponível, quando conferir composição, comparar peça, posição, medidas e campos com o esperado. Vínculo inválido ou capacidade ausente impede a operação dependente. | Risco de efeito incorreto. Usar cópias e impedir produção quando não houver validação. |
| ENG-005 | Dadas saídas provisórias e confirmadas, quando houver queda ou falha, reconciliar antes de repetir qualquer exportação. Exercitar I–K com falhas controladas. | Risco de perda ou duplicação. Preservar mestre, checkpoints, dados e arquivos confirmados na recuperação. |
| ENG-006 | Dado instalador e autorização verificáveis, quando instalar e operar em ambiente representativo, validar os gates do candidato. Testar autorização inválida, revogação, recuperação, atualização interrompida e assinatura inválida. | Risco de autorizar indevidamente ou danificar projetos. Suspender liberação e comprovar estratégia de restauração ou rollback. |

Preserve e teste a autorização desde o primeiro caso protegido no núcleo e conector. Operações protegidas devem falhar sem autorização válida. Elementos futuros como B/D04, L e demais expansões dependem de validação e priorização D10.
