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
