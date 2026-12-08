# ENG-002 — Plugin de prova para TraceDraw

O comando duplica uma amostra sintética 45 mm à direita na página corrente. A prova exercita a API de plugins JavaScript e o mesmo motor do TraceDraw pelo MCP local via stdin e stdout. Consulte o [cartão](../../../docs/engenharia/BACKLOG.md#eng-002--prova-de-integração-com-tracedraw) e as [evidências](../../../docs/engenharia/VERIFICACAO.md#eng-002--prova-de-integração-com-tracedraw).

## Reproduzir no editor

1. Na raiz do repositório, copie o mestre e abra a cópia com um perfil temporário. Substitua `/caminho/para/tracedraw` pelo executável instalado.

   ```sh
   grade_probe_dir=$(mktemp -d)
   cp connectors/tracedraw/eng-002/grade-eng-002-master.svg "$grade_probe_dir/grade-eng-002-working.svg"
   XDG_CONFIG_HOME="$grade_probe_dir/config" XDG_CACHE_HOME="$grade_probe_dir/cache" \
     XDG_DATA_HOME="$grade_probe_dir/data" /caminho/para/tracedraw "$grade_probe_dir/grade-eng-002-working.svg"
   ```

2. Em **Tools → Plugins → Install Plugin**, escolha [grade-probe.js](grade-probe.js). Também é possível abrir **Tools → Plugins → New Plugin**, substituir o texto pelo conteúdo de `grade-probe.js` e clicar em **Install as Plugin**. Este segundo caminho foi exercitado no Linux.
3. Execute **Tools → Plugins → Duplicar amostra do Grade (ENG-002)** sem selecionar objeto. A barra de estado deve informar que é preciso selecionar a amostra e a página deve continuar com um único objeto.
4. Selecione o retângulo azul e execute o mesmo comando. A página deve mostrar um segundo retângulo idêntico à direita. Pressione **Ctrl+Z** para desfazer a duplicação em uma etapa.
5. Feche a cópia sem salvar. Para remover o plugin de um perfil persistente, use **Tools → Plugins → Plugin Manager → Remove**.

## Executar o ensaio automatizado

No Linux, na raiz do repositório, indique o executável que executa `--mcp`. Para um AppImage sem FUSE, extraia em um diretório temporário com `--appimage-extract` e aponte para `squashfs-root/usr/bin/tracedraw`.

```sh
python3 connectors/tracedraw/eng-002/verify.py /caminho/para/tracedraw
```

O ensaio foi executado com Python 3.12 e usa a biblioteca padrão. Verifica capacidades antes de abrir a cópia, mede a geometria e confere IDs, seleção, desfazer e o hash do SVG. O caso de `Duplicate` indisponível substitui apenas a seleção no ambiente JavaScript de teste, mantendo a execução no motor real.

## Limites da prova

- O plugin confere o título, a seleção, o centro e as medidas da curva do SVG de ensaio. A comparação usa 0,001 mm para absorver o arredondamento dessa importação. Contornos diferentes com o mesmo centro e dimensões podem passar. A cópia isolada protege o mestre.
- No TraceDraw 0.59.0, `document_info` expôs IDs e limites em milímetros. O retângulo SVG foi importado como curva e o eixo Y observado foi ascendente. D02 e D03 permanecem abertas quanto à estabilidade de identidade e à calibração geral.
- A versão `0.1.0` é a do plugin de prova. `2024-11-05` é a versão MCP observada. O enquadramento e a negociação do contrato do Grade permanecem em D07. A prova usa `--mcp`, em processo separado, com o transporte do TraceDraw e sem abrir porta TCP.
- Para o futuro conector CorelDRAW, podem ser reutilizados os cenários e os critérios de verificação do Grade. A descoberta de capacidades e a chamada de duplicação são específicas da API de cada editor.

[Ajuda de plugins](https://tracedraw.github.io/tracedraw/help/en/customize/plugins.html) · [MCP do TraceDraw 0.59.0](https://github.com/tracedraw/tracedraw/blob/v0.59.0/docs/behavior/mcp.md)
