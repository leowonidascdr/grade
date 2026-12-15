# Trabalhar no Grade

1. Antes de editar, leia as [referências vigentes](docs/especificacoes/MANIFESTO.md), o [estado](docs/engenharia/ESTADO.md), a tarefa no [backlog](docs/engenharia/BACKLOG.md), as [ADRs](docs/adr/README.md) pertinentes, o código e os testes. Veja o estado do Git.
2. Siga os IDs e aceites da especificação. Leve conflitos, decisões em aberto e mudanças de contrato ao responsável.
3. Trabalhe em uma única tarefa pronta e em branch curta a partir de `main`, segundo o [fluxo](docs/engenharia/FLUXO.md).
4. Para regras, invariantes e defeitos, escreva o teste, demonstre a falha relevante, implemente o mínimo e refatore com os testes verdes.
5. Preserve o monólito modular, as fronteiras hexagonais e o isolamento dos conectores. Mantenha código em inglês e documentação em português.
6. Justifique dependências, abstrações e mudanças de contrato. Use APIs verificadas nas versões adotadas.
7. Represente falhas explicitamente. Preserve warnings e testes. Fakes e stubs ficam restritos aos contextos que os identificam como tais.
8. Execute `sh scripts/verify.sh` e os testes da tarefa. Registre comandos, resultados e verificações pendentes.
9. Preserve referências originais, dados externos, chaves, licenças de produção, credenciais e trabalho alheio.
10. Aguarde revisão humana e gates aplicáveis antes de concluir ou integrar. Push, publicação e distribuição exigem autorização.
11. Atualize os registros e entregue diff, evidências, riscos, limitações e ponto de retomada.

Se a ferramenta de IA não ler este arquivo automaticamente, indique `AGENTS.md` no início da sessão.

## Estilo de resposta no terminal

Preserve os resultados e dados relevantes, mas apresente-os em linguagem clara e de leitura leve (baixo esforço cognitivo):

- **Linguagem simples, sem jargão desnecessário:** a resposta é um resumo executivo dos resultados. Evite siglas técnicas, flags de linha de comando, nomes internos de funções, structs ou códigos de motivo (como `RSS`, `tracedraw_render::...`, `BoundedWriter`, `memory_capped`) quando não forem estritamente necessários para entender o que aconteceu — use equivalentes naturais em português (ex.: `Pico de RAM`, `RAM após a primeira exportação`, `limite de memória`, `77 testes automatizados aprovados`). Aprofunde em termos e detalhes internos apenas quando o usuário solicitar.
- **Seções numeradas (`## 1. ...`):** divida entregas, relatórios e investigações em blocos curtos, um assunto por seção.
- **Parágrafos curtos e respiro visual:** use 1 a 2 frases por parágrafo, com linha em branco entre blocos; evite paredes de texto e bullets longos com múltiplos parênteses aninhados.
- **Tabelas bem espaçadas e escaneáveis:** continue usando tabelas (preferindo 2 a 4 colunas, rótulos legíveis para humanos, números alinhados à direita `---:` e **negrito** nos valores vencedores ou críticos). Quando as células tiverem texto que pode quebrar em mais de uma linha, insira uma **linha vazia de espaçamento (`| | |`) entre cada linha de dados** para deixar claro onde termina uma linha e começa a próxima, mantendo o texto de cada célula enxuto.
- **Progressões em tabela dedicada:** para séries como uso de memória por unidade, use uma tabela estreita própria em vez de embutir números em prosa.
- **Negrito estratégico:** destaque métricas-chave, achados críticos e conclusões em uma frase; não coloque parágrafos inteiros em negrito.
- **Bullets curtos e checklists `✅`:** uma ideia por bullet, começando pelo ganho ou conclusão; use `✅` (um item por linha) para validações e verificações concluídas.
- **Fechamento limpo:** conclua com recomendação ou próximos passos objetivos e, quando aplicável, uma linha final curta com commits e estado do repositório.
