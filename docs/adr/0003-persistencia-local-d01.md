# ADR-0003 — Persistência local de catálogo, biblioteca de modelos e projetos (D01)

- Estado — aceita para desenvolvimento (deliberação do responsável em 19/12/2026; Incremento 1 integrado em `e2cd276` / PR #29; Incremento 2 em revisão local)
- Data — 2026-12-19
- Responsável pela revisão — Responsável pelo produto
- Tarefa — ENG-003 (D01, PRJ-01, CAT-01–07, TAM-01–04, MED-01–04, MOD-01, MOD-04)

## Contexto

Até o Marco 4, apenas a produção em lote dispunha de persistência durável (`crates/grade-batch-store`). Catálogo, grupos de tamanhos, medidas, biblioteca de modelos, projetos, listas, vínculos e aprovações permaneciam exclusivamente em memória. Para viabilizar o uso contínuo do aplicativo e a posterior ligação à interface gráfica sem retrabalho, tornou-se necessário resolver `D01` (formato, migrações, retenção de revisões, referência de artes originais e recuperação de vínculos quebrados).

As [Decisões tecnológicas §6](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt) já fixam SQLite via `rusqlite` incorporado (`bundled`), consultas SQL diretas sem ORM, separação entre banco global (configurações, catálogo e biblioteca de modelos) e banco individual por projeto (dados do projeto, fila, histórico e checkpoints), preservando artes originais e exportações no sistema de arquivos.

## Alternativas

- **Arquivo único global para tudo (catálogo, modelos e todos os projetos):** simplifica abertura, mas acopla falhas/corrupções entre projetos independentes e contraria a separação definida nas decisões tecnológicas §6.
- **Incorporar cópias das artes originais dentro do banco ou pasta do projeto:** evita quebra imediata ao mover arquivos, mas multiplica o consumo de disco com artes pesadas (`.cdr`, `.tdraw`, imagens de alta resolução) e duplica a fonte de verdade.
- **Limpar automaticamente revisões antigas de modelos:** mantém a lista menor, mas aumenta o risco de perda de histórico e exige heurísticas de expurgo; como cada revisão guarda apenas regras, peças, medidas e vínculos (alguns kilobytes), a retenção integral tem custo desprezível.
- **Confiar apenas no nome do arquivo ao reapontar arte movida:** mais permissivo, porém permite substituir silenciosamente a arte-mestre quando o operador escolhe por engano outro arquivo homônimo em pasta diferente.

## Decisão

Em 19/12/2026, o responsável deliberou e aprovou o seguinte desenho para `D01`, entregue em dois incrementos:

1. **Separação de bancos SQLite locais (`crates/grade-store`):**
   - **Banco global** (Incremento 1): armazena configurações do aplicativo, catálogo compartilhado (seções, subseções, vestimentas, representações visuais, grupos de tamanhos, dimensões, tamanhos e medidas físicas/percentuais), biblioteca de modelos com revisões imutáveis e índice de projetos salvos (`project_index` e `project_model_usage`).
   - **Banco individual por projeto** (Incremento 2): um arquivo SQLite por projeto nomeado pela **identidade interna estável** (`project_id`), nunca pelo nome exibido ao usuário. O usuário pode renomear projetos livremente na interface (`PRJ-01`) sem mover arquivos em disco nem quebrar histórico, vínculos ou lotes.
2. **Retenção integral de revisões de modelos (opção 1 — segurança máxima):**
   - Todas as revisões salvas na biblioteca de modelos permanecem guardadas (`MOD-01`), com numeração monotônica por família de modelo (números de versão não são reciclados).
   - Uma revisão só pode ser excluída manualmente quando **nenhum projeto salvo depender dela**, reforçado tanto no núcleo/adaptador quanto por chave estrangeira `ON DELETE RESTRICT` no banco global.
3. **Artes originais por referência e verificação rigorosa ao reapontar (`MOD-04`):**
   - Projetos e revisões guardam apenas o **caminho do arquivo original** acompanhado da sua assinatura SHA-256 de conteúdo (nunca duplicam a arte pesada).
   - Ao reapontar um arquivo movido ou ausente (Incremento 2), o Grade verifica a assinatura real do conteúdo: se o conteúdo for **idêntico** ao original vinculado, atualiza o caminho com segurança; se for **diferente** (mesmo com o mesmo nome em outra pasta), bloqueia a troca silenciosa, avisa explicitamente, exige confirmação para substituição e invalida vínculos/prévias para nova conferência.
4. **Durabilidade, segurança e migrações:**
   - Reaproveita `rusqlite 0.44` (`bundled`), `serde`/`serde_json` e `sha2 0.11` já fixados em `Cargo.lock` (**zero novas dependências externas**), mantendo `grade-core` 100% puro e livre de I/O ou SQLite (`#![forbid(unsafe_code)]`).
   - Configura `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = FULL`, `PRAGMA foreign_keys = ON` e `PRAGMA busy_timeout = 5000`.
   - Rejeita symlinks e reparse points/junctions NTFS no caminho do banco e dos backups.
   - Controla o esquema por `PRAGMA user_version` em transação `IMMEDIATE`. Sempre que houver atualização de esquema (`0 < version < CURRENT`), gera automaticamente um backup consistente via `VACUUM INTO` em arquivo separado antes de aplicar as migrações e falha explicitamente para versões futuras desconhecidas (`version > CURRENT`), sem destruir o arquivo original.
   - Toda leitura do banco reconstrói os objetos de domínio por métodos puros `restore(...)` em `grade-core`, validando todas as invariantes (nomes, unicidade, referências de medidas, formato/tamanho ≤ 400 KB de imagens, regras válidas de elementos/áreas/vínculos).

## Consequências e riscos

- **Benefícios:** preserva isolamento hexagonal, protege projetos antigos contra alterações silenciosas de modelos, evita troca acidental de arte homônima e garante migrações reversíveis via backup consistente pré-migração.
- **Riscos residuais:** um arquivo de arte movido para outra máquina ou renomeado exige reapontamento manual assistido; falhas físicas de armazenamento ou remoção externa do diretório de backups continuam fora do controle do aplicativo.
- **Compatibilidade e reversão:** não altera o contrato IPC `0.3.0-phase3`, `deny.toml` nem dependências externas. Reversível de forma limpa pela retirada do crate `crates/grade-store` e das funções puras de snapshot/restore adicionadas em `grade-core`, sem afetar bancos de produção existentes.

## Critérios de verificação

- Testes de domínio em `grade-core` comprovando ida e volta (`snapshot`/`restore`), rejeição de invariantes corrompidos (duplicatas, percentual na referência, imagem acima de 400 KB, revisão em uso) e preservação de contadores de sequência.
- Testes de integração reais em `crates/grade-store` com SQLite em disco comprovando: persistência e reabertura integral do catálogo (árvore profunda, ícones, imagens, grupos, prefixo/sufixo, medidas físicas/percentuais) e da biblioteca de modelos (múltiplas versões preservadas, bloqueio de exclusão em uso, exclusão permitida quando livre, não reutilização de número de versão), configurações do aplicativo, índice de projetos com renomeação sem troca de arquivo, backup consistente via `VACUUM INTO`, migração automática a partir de esquema anterior com backup preservado, rejeição de versão futura/corrompida e rejeição de symlink no caminho do banco/backup.
- Execução completa de `sh scripts/verify.sh` e CI em Ubuntu 24.04 e Windows 2022.

## Referências

- [Especificação funcional — PRJ-01, CAT-01–07, TAM-01–04, MED-01–04, MOD-01, MOD-04 e D01](../especificacoes/Grade_Especificacao_Funcional.txt)
- [Decisões tecnológicas §6 — Persistência local](../especificacoes/decisoes_tecnologicas_e_licenciamento.txt)
- [Diretrizes de engenharia §13 — Marco 2](../especificacoes/Grade_Diretrizes_Engenharia_de_Software.txt)
- [Manifesto de referências vigentes](../especificacoes/MANIFESTO.md)
