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

## Método de trabalho para qualquer agente

Siga as etapas abaixo mesmo sem acesso à conversa anterior, a extensões ou a outros modelos. Use os registros do repositório como memória do projeto. Se a habilidade local `grade-workflow` estiver disponível, consulte-a como apoio. Mantenha um único backlog e uma única fonte para cada decisão.

### 1. Retomar e delimitar

- Identifique o pedido atual. Uma pergunta pede explicação, uma investigação pede evidências e uma implementação pede mudança verificável. Em revisão, examine o trabalho sem alterar o objeto revisado.
- Confira `git status -sb`, `git log -1 --oneline`, `git diff`, `git diff --cached` e os arquivos novos. Compare com o cartão e as últimas [evidências](docs/engenharia/VERIFICACAO.md). Preserve trabalho em curso, inclusive o que ainda não tem commit.
- Retome primeiro a etapa incompleta. Para um cartão novo, confira a base atualizada de `main` e abra uma branch curta. Isole mudanças independentes. Se o responsável mudar a prioridade, registre onde a tarefa anterior parou e como retomá-la.
- Informe em português o objetivo observável, os IDs e aceites aplicáveis, a base, o risco principal e como demonstrará o resultado. Para uma investigação, declare a hipótese e o que permitiria refutá-la.

### 2. Decidir e coordenar

- Prossiga com escolhas locais, reversíveis e já autorizadas. Diante de uma decisão de produto em aberto, explique o efeito prático com um exemplo, apresente alternativas e recomende uma delas com justificativa. Pergunte apenas o necessário e continue o trabalho independente da resposta.
- Confira autorizações anteriores antes de perguntar novamente. Registre a decisão, a data, o alcance e o que ficou adiado. Diferencie autorização para ensaiar, aceite visual, aprovação de regra, revisão do diff e liberação comercial. Uma aprovação parcial vale para o recorte demonstrado.
- Atue como coordenador. Quando autorizado e disponível, use `agy models` para identificar Gemini Neon (xHigh) e Claude Sonnet 5.5. Distribua perguntas independentes da mesma tarefa, como propor casos de borda e procurar falhas no método. Evite edições concorrentes nos mesmos arquivos.
- Forneça aos auxiliares apenas o contexto necessário, preferindo exemplos sintéticos. Proteja dados de clientes e segredos. Confira sugestões contra a documentação, o código e os testes. Se uma ferramenta faltar, execute a análise diretamente e indique eventual lacuna. A decisão de aceite continua humana.
- Em trabalhos demorados, comunique avanços verificáveis, descobertas que mudem o plano e bloqueios. Se o responsável corrigir uma premissa, reavalie a interpretação e atualize os critérios afetados.

### 3. Executar e demonstrar

1. Traduza cada aceite em exemplos de entrada, ação e resultado esperado. Inclua limites, falhas e efeitos que devem ser preservados. Confira a situação da base antes de atribuir uma falha à mudança.
2. Para comportamento novo ou defeito, execute o teste antes da correção e confirme a causa da falha. Faça a menor mudança completa, repita o teste, refatore e execute novamente. Para documentação, confira referências, consistência e diff.
3. Investigue resultados inesperados com hipóteses testáveis. Registre o esperado e o observado. Confira a intenção do usuário antes de classificar uma diferença visual como defeito ou alterar uma regra.
4. Execute os testes específicos, `sh scripts/verify.sh` e `git diff --check`. Inspecione o diff integral contra a base, incluindo arquivos novos. Se algo mudar depois, repita as verificações afetadas e identifique qual versão cada resultado cobre.

### 4. Ensaiar com editor e dados reais, quando aplicável

- Comece com um exemplo sintético de resultado conhecido. Depois use cópias isoladas dos arquivos autorizados. Confira a integridade dos originais antes e depois. Mantenha dados externos, imagens e relatórios privados fora do Git.
- Identifique o motor, a versão, o ambiente, a entrada, a referência física, as unidades, a resolução e as partes simuladas. Registre avisos de importação, objetos ignorados e limitações. Separe execução real do editor, autorização de laboratório e disponibilidade em produção.
- Compare o resultado com uma referência independente. Em geometria, meça o vetor salvo em milímetros e a prévia em pixels por eixo, usando a calibração efetiva. Controle recortes e vazados intencionais. Introduza desvios conhecidos para verificar se o método detecta falhas.
- Entregue exemplos visuais comparáveis e medições por caso quando ajudarem na decisão. Registre como reproduzi-los mesmo se os temporários desaparecerem. Diferencie valor medido, limite proposto, limite aprovado e regra efetivamente implementada.

### 5. Revisar, integrar e acompanhar

- Apresente o diff exato para revisão, com riscos e evidências. Para commits, selecione explicitamente os arquivos do cartão, confira o conteúdo preparado e use o prefixo e o ID previstos no fluxo.
- Com autorização, publique a branch e use o [modelo de PR](.github/PULL_REQUEST_TEMPLATE.md). Vincule a revisão humana ao diff ou commit correspondente. Se o conteúdo mudar, destaque o incremento e obtenha revisão da nova versão antes de integrar.
- Confira a base, o commit remoto e os checks da [matriz vigente](.github/workflows/ci.yml). Acompanhe até o resultado. Em caso de falha, examine os logs e diferencie regressão de indisponibilidade da infraestrutura. Um check pendente, ignorado ou bloqueado continua sem aprovação.
- Integre por PR somente a versão aprovada, com autorização e checks obrigatórios verdes. Confira o conteúdo integrado, acompanhe a CI do commit de merge em `main` e registre o resultado. Preserve alterações locais ao sincronizar. Não declare o cartão concluído com verificação obrigatória pendente.

### 6. Deixar o trabalho retomável

Atualize o [cartão](docs/engenharia/BACKLOG.md), o [estado](docs/engenharia/ESTADO.md) e a [verificação](docs/engenharia/VERIFICACAO.md) conforme o escopo. Mantenha nos registros técnicos os detalhes necessários para repetir o trabalho. Na resposta ao responsável, resuma o que mudou, o que foi comprovado e o que ainda exige decisão.

| Registro | Conteúdo mínimo |
|---|---|
| Escopo | Cartão, requisitos, aceites, decisões e exclusões |
| Versão | Branch, base, commit ou diff local, PR e merge quando existirem |
| Evidências | Ambiente, comandos, resultados, falhas e correções, links e limitações |
| Retomada | Estado real, pendências, risco, próxima ação e condição para avançar |

## Estilo de resposta no terminal

Preserve os resultados e dados relevantes, mas apresente-os em linguagem clara e de leitura leve (baixo esforço cognitivo):

- **Linguagem simples, sem jargão desnecessário:** a resposta é um resumo executivo dos resultados. Evite siglas técnicas, flags de linha de comando, nomes internos de funções, structs ou códigos de motivo (como `RSS`, `tracedraw_render::...`, `BoundedWriter`, `memory_capped`) quando não forem estritamente necessários para entender o que aconteceu — use equivalentes naturais em português (ex.: `Pico de RAM`, `RAM após a primeira exportação`, `limite de memória`, `77 testes automatizados aprovados`). Aprofunde em termos e detalhes internos apenas quando o usuário solicitar.
- **Seções numeradas (`## 1. ...`):** divida entregas, relatórios e investigações em blocos curtos, um assunto por seção.
- **Parágrafos curtos e respiro visual:** use 1 a 2 frases por parágrafo, com linha em branco entre blocos; evite paredes de texto e bullets longos com múltiplos parênteses aninhados.
- **Tabelas compactas e escaneáveis:** prefira 3 a 5 colunas, rótulos legíveis para humanos (ex.: `1 faixa`, `2 faixas`, `Anterior`, sem flags nem identificadores internos), números alinhados à direita (`---:`) e **negrito** apenas nos valores vencedores ou críticos.
- **Progressões em tabela dedicada:** para séries como uso de memória por unidade, use uma tabela estreita própria em vez de embutir números em prosa.
- **Negrito estratégico:** destaque métricas-chave, achados críticos e conclusões em uma frase; não coloque parágrafos inteiros em negrito.
- **Bullets curtos e checklists `✅`:** uma ideia por bullet, começando pelo ganho ou conclusão; use `✅` (um item por linha) para validações e verificações concluídas.
- **Fechamento limpo:** conclua com recomendação ou próximos passos objetivos e, quando aplicável, uma linha final curta com commits e estado do repositório.
