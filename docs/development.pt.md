# Desenvolvimento

[← Voltar ao README](../README.pt.md) · [English](development.md) · [Español](development.es.md) · **Português**

- [Configuração](#configuração)
- [Testes](#testes)
- [Estrutura do código](#estrutura-do-código)
- [Adicionar um formato de registro](#adicionar-um-formato-de-registro)
- [Empacotamento portátil](#empacotamento-portátil)
- [Builds e releases no CI](#builds-e-releases-no-ci)
- [Design](#design)

## Configuração

Requer Rust (`rustup`) e, no Windows, as Visual Studio Build Tools com a
carga de trabalho "Desktop development with C++". O frontend é HTML/CSS/JS
puro em `ui/`, sem etapa de build: não é preciso Node nem npm.

```sh
cargo install tauri-cli --version "^2.0.0" --locked   # uma única vez
cd src-tauri
cargo tauri dev     # janela de desenvolvimento, recarrega o lado Rust ao recompilar
```

## Testes

```sh
cd src-tauri
cargo test          # engine.rs, formats/, shapefile.rs, rx/
cargo clippy
```

Os testes com dados reais não rodam por padrão; os arquivos não fazem parte
do repositório:

```sh
# Busca e valida tudo o que houver em uma pasta; com BONCONVERTER_OUT_DIR também converte.
BONCONVERTER_SAMPLES=<pasta> cargo test --release scan_real_folder -- --ignored --nocapture
# Lê uma prescrição e a exporta para todos os monitores.
BONCONVERTER_RX=<arquivo-ou-pasta> BONCONVERTER_RX_OUT=<pasta> cargo test rx_real_file -- --ignored --nocapture
# Lê (e regrava) todos os arquivos de prescrição nativos (.sfv, .srm, .pre, Vcom, ISOXML, .cn1) encontrados em uma pasta.
BONCONVERTER_SAMPLES=<pasta> cargo test -- --ignored --nocapture rx::import rx::native
```

## Estrutura do código

| Caminho | O que contém |
|---|---|
| `src-tauri/src/formats/` | Um módulo por formato de registro (`detect()`, `check()`, `parse()`), registrado em `formats::registry()`. |
| `src-tauri/src/engine.rs`, `shapefile.rs` | A conversão genérica e o gravador de SHP/SHX/DBF/PRJ. |
| `src-tauri/src/rx/` | Prescrições: leitura (`read.rs`, `import/`), perfis de monitor (`profiles.rs`), gravadores nativos (`native/`) e exportação (`mod.rs`). |
| `src-tauri/src/commands.rs` | Os comandos Tauri que a interface chama. |
| `ui/` | A interface (`app.js`, `rx.js`, traduções em `i18n.js`). |

A suavização de bordas vem de uma crate externa fixada por tag de git em
`src-tauri/Cargo.toml`; as correções do motor de suavização vão para esse
repositório.

## Adicionar um formato de registro

1. Crie `src-tauri/src/formats/<marca>_<formato>.rs` com:
   - `detect()`: encontra os candidatos (um arquivo ou uma pasta de talhão,
     conforme o formato) filtrando o índice de arquivos montado uma única vez
     por busca. Tem que ser leve e ignorar em silêncio o que só compartilha a
     extensão (qualquer `.csv`).
   - `parse()`: decodifica cada unidade em `Feature`s genéricas.
   - `check()`, se necessário: o que é mesmo do monitor, mas está vazio ou
     danificado, é rejeitado aqui e listado como não conversível. Por padrão
     ele analisa o arquivo inteiro; `empty_reason()` dá o motivo.
2. Registre-o em `formats::registry()`.
3. Se um arquivo gerar várias saídas (como o Raven: uma camada por produto),
   o `detect()` retorna um grupo por saída, diferenciados por `sub_unit`.
4. Se as colunas de dose não tiverem nome de dose (o ControlAgro usa `DS`,
   `DF`), declare-as em `dose_fields()` para que a pré-visualização pinte o
   mapa de acordo com elas.
5. Documente as colunas de saída em [log-formats.pt.md](log-formats.pt.md).

Não é preciso mexer em `shapefile.rs` (o gravador é genérico, para pontos,
polígonos e linhas) nem na interface.

## Empacotamento portátil

```sh
cargo tauri build
```

- **Windows**: o `.exe` avulso em `src-tauri/target/release/bonconverter.exe`
  (roda sem instalar; o WebView2 vem no Windows 10/11), renomeado para
  `BonConverter_vX.Y.Z.exe` (o CI faz isso). O instalador NSIS/MSI que o
  `cargo tauri build` também gera não é necessário.
- **Linux**: o `.AppImage` em `src-tauri/target/release/bundle/appimage/`, um
  único arquivo executável.
- **macOS**: compacte em `.zip` o `.app` de `src-tauri/target/release/bundle/macos/`.
  Sem um certificado Apple Developer não é possível assiná-lo nem notarizá-lo,
  então o Gatekeeper avisa na primeira vez que ele é aberto (clique direito →
  Abrir).

Cada sistema operacional só consegue gerar o seu próprio pacote (o Tauri
compila de forma nativa): os builds de Linux e macOS têm que ser feitos
nesse sistema, ou no CI.

## Builds e releases no CI

`.github/workflows/build.yml` compila Windows/Linux/macOS em paralelo em
runners do GitHub.

- **Manualmente, sem release**: aba *Actions* → "Build" → *Run workflow*.
  Os três builds ficam como artefatos para download dessa execução (são
  apagados após 90 dias).
- **Criar a tag de uma versão** compila os três e cria um GitHub Release com
  os arquivos anexados:
  ```sh
  git tag vX.Y.Z
  git push origin vX.Y.Z
  ```
  Antes, atualize a versão em `src-tauri/Cargo.toml` e em `src-tauri/tauri.conf.json`
  (e `APP_RELEASE_DATE` em `commands.rs`): o build falha se essas duas
  versões não coincidirem entre si ou com a tag.

## Design

Tema inspirado no "Dark Modern" do VS Code: fundo `#1f1f1f`/`#181818`,
fontes Segoe UI / Consolas (veja `ui/styles.css`), com o verde/turquesa do
ícone como destaque. Um único tema escuro, sem modo claro.

O ícone (`src-tauri/icons/source-icon-1024.png`) é um quadrado azul-marinho
com o glifo turquesa "sync_alt" do Material Icons (Apache-2.0), sem nenhum
logotipo do Google ou de terceiros. Para gerá-lo de novo depois de alterar a
imagem de origem:

```sh
cargo tauri icon src-tauri/icons/source-icon-1024.png
```

As capturas de tela em `docs/images/` são tiradas do aplicativo com dados
sintéticos (talhões e doses inventados), não de fazendas reais.
