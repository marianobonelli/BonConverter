<div align="center">

<img src="src-tauri/icons/128x128@2x.png" alt="Ícone do BonConverter" width="112" />

<h1>BonConverter</h1>

<p><strong>Abra os dados que o seu monitor agrícola grava e carregue prescrições em qualquer monitor.</strong></p>

<p>Converte para shapefile os registros brutos de plantadeiras, adubadoras e pulverizadores, e grava prescrições de dose variável no formato que cada monitor lê. Sem o software de cada marca.</p>

[![Build](https://github.com/marianobonelli/BonConverter/actions/workflows/build.yml/badge.svg)](https://github.com/marianobonelli/BonConverter/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/marianobonelli/BonConverter?display_name=tag)](https://github.com/marianobonelli/BonConverter/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Plataformas](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-555)

[English](README.md) · [Español](README.es.md) · **Português**

[**Download**](https://github.com/marianobonelli/BonConverter/releases/latest) ·
[Registros de trabalho](docs/log-formats.pt.md) ·
[Prescrições](docs/prescriptions.pt.md) ·
[Desenvolvimento](docs/development.pt.md)

</div>

![BonConverter convertendo registros do Verion](docs/images/work-records.png)

## Recursos

- **Portátil:** um único executável por sistema operacional. Sem instalação
  nem dependências.
- **Sem internet:** tudo roda no seu computador; nenhum dado sai dele.
- **Detecção automática:** escolha uma pasta (ou arraste-a para a janela) e o
  BonConverter encontra todos os formatos de monitor que há nela, percorrendo
  as subpastas.
- **Validado antes de converter:** os arquivos sem dados aparecem à parte,
  com o motivo e o que fazer.
- **Um shapefile por arquivo, ou um unificado por formato**, opcionalmente em
  `.zip`, pronto para o QGIS ou qualquer SIG.
- **Prescrições para 30 perfis de monitor** (beta): a pasta do pendrive, o
  nome do arquivo, as colunas e a unidade de semente que cada um pede, com
  bordas suavizadas.
- **Interface em português, espanhol e inglês.**

## Como funciona

```mermaid
flowchart LR
    L1["Registros de trabalho"]:::label ~~~ A["Logs do monitor<br/>Verion · TIM · ControlAgro<br/>Leaf · Microelect · Raven"] --> B(("BonConverter")) --> C["Shapefiles em WGS84<br/>pontos · polígonos · linhas<br/>para QGIS ou outro SIG"]
    L2["Prescrições"]:::label ~~~ D["Mapa de prescrição<br/>shapefile · GeoJSON · .zip<br/>ou o de outro monitor"] --> E(("BonConverter")) --> F["Pendrive pronto para<br/>o monitor escolhido<br/>pasta · nome · colunas"]
    classDef label fill:none,stroke:none,font-weight:bold
```

## Download

Baixe a versão mais recente em
[Releases](https://github.com/marianobonelli/BonConverter/releases/latest):

| Sistema | Arquivo | Como abrir |
|---|---|---|
| Windows | `BonConverter_vX.Y.Z.exe` | Execute. Sem instalador; o WebView2 já vem no Windows 10/11. |
| Linux | `BonConverter_vX.Y.Z.AppImage` | `chmod +x *.AppImage` e execute. |
| macOS | `BonConverter_vX.Y.Z_macos.zip` | Descompacte e abra o `BonConverter.app` com clique direito → Abrir na primeira vez (o app não é assinado pela Apple). |

## Registros de trabalho

1. Escolha a **pasta de entrada**: ela pode ter subpastas com arquivos de um
   ou de vários monitores misturados.
2. Confira os **formatos detectados**, com a quantidade de pontos ou
   polígonos de cada talhão, e veja qualquer um deles no mapa.
3. Escolha a **pasta de saída** e se prefere um shapefile por arquivo ou um
   unificado por formato.
4. Clique em **Converter**. Se um talhão falhar, os outros continuam e o
   relatório diz qual e por quê.

| Monitor | Arquivos | Saída |
|---|---|---|
| Verion (Vcom 7.0 / 10.0) | `WorkReg.txt` | Pontos |
| TIM (CS-Oro) | `.gbd` | Pontos |
| ControlAgro (CAS 4500 / 4800 / 5100) | `.CSV` diários | Pontos |
| Leaf Agrotronics (Map 7 / Orizon) | `.log` | Pontos |
| Microelect (Siembra / Máster) | `Descripcion.txt` + `L0.txt` | Pontos |
| Microelect (ME-950S) | `.kml` | Polígonos |
| Raven (CR7 / CR12) | `.jdp` | Polígonos por produto + linhas de guia |

Colunas, unidades e o que cada formato deixa de fora:
**[docs/log-formats.pt.md](docs/log-formats.pt.md)**.

## Prescrições (beta)

![A aba Prescrições](docs/images/prescriptions.png)

Carregue um mapa de prescrição (qualquer shapefile ou GeoJSON de polígonos,
solto ou em `.zip`, ou um arquivo feito para outro monitor), escolha o
monitor e as colunas de dose e grave no pendrive. Antes de gravar, o
BonConverter mostra as doses convertidas, os polígonos e o tamanho do
arquivo, e avisa se os limites do monitor forem ultrapassados.

**Suavizar bordas e área mínima** transformam os degraus dos pixels e as
manchas soltas em zonas limpas, sem buracos nem sobreposições entre elas:

| Original | Suavizado | Suavizado + área mínima |
|:---:|:---:|:---:|
| ![Pixels originais de 10 m](docs/images/rx-original.png) | ![Bordas suavizadas](docs/images/rx-smoothed.png) | ![Bordas suavizadas com área mínima](docs/images/rx-min-area.png) |

**Monitores:**

- **Shapefile:** John Deere · Trimble (clássico e Precision-IQ) · Precision
  Planting · Stara · Leaf Agrotronics · ControlAgro CAS 5100 · Abelardo Cuffia
  (Agrotax) · Müller Elektronik · ARAG · Raven · Topcon · Plantium · Bosch ·
  Hexagon · Ag Leader · Case IH / New Holland (AFS Pro 1200) · Microelect ·
  qualquer monitor que leia shapefiles.
- **Formatos próprios**, gravados sem o software da marca: Verion Vcom ·
  ControlAgro `.sfv` · Case IH / New Holland `.cn1` · TIM `.srm` · D&E `.pre`
  · ISOBUS (ISOXML `TASKDATA`).

Modelos, pastas do pendrive, colunas, unidades e limites de cada um:
**[docs/prescriptions.pt.md](docs/prescriptions.pt.md)**.

> [!WARNING]
> Nem todos os perfis foram testados em um equipamento real ainda. **Sempre
> confira a prescrição no monitor antes de trabalhar com ela.**

## Como contribuir

Relatos de erros, novos monitores e formatos, perfis testados em
equipamentos reais, correções e traduções são bem-vindos. Veja
[CONTRIBUTING.md](CONTRIBUTING.md) (em inglês) e [docs/development.pt.md](docs/development.pt.md).

## Aviso legal

- **Projeto independente.** O BonConverter não tem vínculo com nenhum dos
  fabricantes, marcas ou softwares mencionados neste repositório ou no
  aplicativo, nem é endossado, patrocinado ou apoiado por eles. Todas as
  marcas e nomes de produtos pertencem aos seus respectivos donos e são
  usados apenas para identificar os equipamentos e formatos de arquivo com
  os quais o BonConverter é compatível.
- **Finalidade.** O projeto existe para fins educacionais e de
  interoperabilidade: permitir que produtores, agrônomos e prestadores de
  serviço abram os dados que os seus próprios equipamentos gravam e os usem
  com os equipamentos e softwares que escolherem. Ele não inclui nem
  redistribui código, bibliotecas, firmware ou arquivos de nenhum
  fabricante, e não contorna nenhuma proteção contra cópia, verificação de
  licença ou criptografia.
- **Use por sua conta e risco.** O software é fornecido "no estado em que
  se encontra", sem garantia de nenhum tipo (veja a [licença MIT](LICENSE)).
  As prescrições comandam máquinas no campo: confira cada prescrição no
  monitor antes de usá-la e confira os dados convertidos antes de confiar
  neles. Os autores não se responsabilizam por nenhum dano, perda ou
  aplicação incorreta decorrente do seu uso.
- **Os termos dos seus equipamentos.** Você é responsável por usar o
  BonConverter de acordo com os termos de uso dos seus próprios
  equipamentos e softwares.
- **Titulares de direitos.** Se você representa um fabricante e tem alguma
  preocupação sobre este projeto, abra uma issue ou entre em contato com o
  autor, e ela será tratada.

## Licença

[MIT](LICENSE) © Mariano Francisco Bonelli. Desenvolvido por
[Mariano Bonelli](https://www.linkedin.com/in/mariano-francisco-bonelli/).
