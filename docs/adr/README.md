# Decisões de arquitetura

[ADR-0001](0001-ambiente-de-verificacao.md) registra a proposta de automação para a fundação. [Modelo de ADR](MODELO.md).

[ADR-0002](0002-integracao-producao-tracedraw.md) registra a decisão aprovada (v2, para desenvolvimento experimental e homologação) da arquitetura de integração com TraceDraw via worker Rust headless, mantendo MCP headless como referência/alternativa e delimitando CLI e IA local opcional.

[ADR-0003](0003-persistencia-local-d01.md) registra a decisão aprovada em 19/12/2026 para persistência local (`D01`): banco SQLite global (configurações, catálogo, biblioteca de modelos com retenção integral de revisões e índice de projetos) e banco SQLite individual por projeto ancorado em identidade estável, com artes originais por referência e verificação de conteúdo no reapontamento.

As decisões de produto e os limites já aprovados constam no [manifesto de referências](../especificacoes/MANIFESTO.md).
