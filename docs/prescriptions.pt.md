# Prescrições (beta)

[← Voltar ao README](../README.pt.md) · [English](prescriptions.md) · [Español](prescriptions.es.md) · **Português**

Como o BonConverter transforma um mapa de prescrição nos arquivos que cada
monitor lê.

- [Entrada](#entrada)
- [Bordas: suavização e área mínima](#bordas-suavização-e-área-mínima)
- [Saída](#saída)
- [Monitores que leem shapefile](#monitores-que-leem-shapefile)
- [Monitores com formato próprio](#monitores-com-formato-próprio)
- [Antes de usar uma prescrição](#antes-de-usar-uma-prescrição)

![A aba Prescrições](images/prescriptions.png)

## Entrada

- **Um mapa de prescrição:** qualquer shapefile ou GeoJSON de polígonos,
  solto ou em `.zip`, com pelo menos uma coluna numérica de dose. As colunas
  de dose são reconhecidas pelo nome, ou escolhidas manualmente.
- **Uma prescrição feita para outro monitor**, para passá-la de um para
  outro: ControlAgro `.sfv`, TIM `.srm`, D&E `.pre`, Verion Vcom
  (`productN.map/.dat`), ISOXML (`TASKDATA.XML`, a pasta `TASKDATA` ou o seu
  `.zip`) e o cartão `.cn1` da Case IH / New Holland (a pasta ou qualquer
  arquivo dentro dela). Cada produto do arquivo vira uma coluna de dose com o
  nome do produto e a unidade. Os formatos em grade (Vcom, `.srm`, `.pre`,
  ISOXML em grade) são transformados em polígonos juntando as células com a
  mesma dose.

**Coordenadas.** Se o mapa estiver em UTM ou nas faixas Gauss-Krüger da
Argentina (POSGAR 2007/98/94 ou Campo Inchauspe), ele é convertido para
WGS84.

**Nomes de colunas cortados.** O shapefile corta os nomes das colunas em 10
caracteres, e o GDAL desambigua os repetidos deslocados em um ("Dosis
Prescrita 2" vira `Dosis Pr_1`): o BonConverter os reconstrói em ordem para
que uma dose não seja confundida com outra.

## Bordas: suavização e área mínima

Os mapas feitos a partir de pixels têm bordas em degraus, e as prescrições em
grade voltam do mesmo jeito. **Suavizar bordas** as arredonda, mantendo as
zonas encaixadas umas nas outras:

| Original | Suavizado (10 m) | Suavizado (10 m) + área mínima (400 m²) |
|:---:|:---:|:---:|
| ![Pixels originais de 10 m](images/rx-original.png) | ![Bordas suavizadas](images/rx-smoothed.png) | ![Bordas suavizadas com área mínima](images/rx-min-area.png) |

<sub>Mapa sintético de 4 zonas de dose em pixels de 10 m.</sub>

- **Suavizar bordas** (metros): cada borda entre duas zonas é suavizada uma
  única vez e compartilhada pelas duas, então não há buracos nem
  sobreposições. Ela passa pelo meio dos degraus dos pixels, para que a menor
  área possível mude de dose. Experimente de 3 a 5 vezes o tamanho do pixel
  do mapa.
- **Área mínima** (m², até 1 ha): antes de suavizar, as manchas menores que
  isso (pixels soltos, manchinhas) são juntadas à zona vizinha com que
  compartilham mais borda. Essas manchinhas prendem as bordas em cada canto onde se
  encontram três ou quatro zonas; sem elas, as bordas entre as zonas grandes
  ficam arredondadas. Com 2 a 4 pixels o ruído some; valores maiores também
  apagam detalhes reais. Funciona mesmo sem suavizar.
- **Bordas retas** simplifica cada borda em vez de suavizá-la.
- **Reduzir vértices** mantém só os vértices que a curva precisa, para
  monitores com limite de tamanho de arquivo (simplificar sempre os reduz).
- **Suavizar contorno e buracos:** o contorno do talhão e os buracos sem dose
  ficam como estão, a menos que isto esteja ativado. Onde o talhão encosta no
  contorno de outro desenhado separadamente, só o trecho do contato é
  mantido.

O mapa mostra o resultado ao vivo, com a borda original pontilhada por cima,
e quanta área muda de dose.

## Saída

- a **pasta** que o monitor procura (`Rx`, `AgGPS/Prescriptions`,
  `SendTo2020`, `Datos/Mapas`, ...) e um **nome de arquivo** que segue as
  regras dele (8.3 no Agrotax, sem pontos no Plantium, ...);
- as **colunas** que ele lê (livres, fixas por posição como no Agrotax, ou
  uma só `DOSISP` com um arquivo por produto como no Stara);
- a **unidade** da semente (sementes/ha, milhares/ha, por metro linear ou a
  cada 10 m, usando o espaçamento entre linhas) e o arredondamento que ele
  aceita;
- polígonos de uma só parte em WGS84.

Antes de gravar, mostra como vai ficar o resultado (doses convertidas com a
sua área, número de polígonos, tamanho) e avisa se os limites do monitor
forem ultrapassados. Cada perfil também traz os passos para carregar o mapa
no monitor: o aplicativo os mostra quando você o escolhe. Os requisitos de
cada monitor estão reunidos em
[`src-tauri/src/rx/profiles.rs`](../src-tauri/src/rx/profiles.rs).

## Monitores que leem shapefile

Todos recebem um shapefile WGS84 (`.shp`, `.shx`, `.dbf` e `.prj`, salvo
indicação em contrário). "Colunas livres" significa uma coluna por produto,
`SEMILLA` (semente) e `FERTI` (`FERTI2`… se houver mais), e a coluna é
escolhida no monitor. A semente é convertida para a unidade que cada monitor
pede; para converter para sementes por metro é preciso o espaçamento entre
linhas. O fertilizante e os outros produtos passam como estão (kg/ha, l/ha).

| Monitor | Modelos | Pasta no pendrive | Colunas | Semente em | Observações |
|---|---|---|---|---|---|
| Genérico | Qualquer monitor que leia shapefile | raiz | livres | a da prescrição | Nome de até 20 caracteres, sem espaços nem acentos. |
| John Deere | GreenStar 2 (2600), GreenStar 3 (2630), Gen 4 (4600/4200/4640/4240), G5 | `Rx` | livres | a da prescrição | A coluna e a unidade são escolhidas ao importar. Pendrive de 32 GB ou menos. |
| Trimble clássico | EZ-Guide 500, CFX-750/FM-750, FmX/FM-1000 (e TMX-2050/XCN-2050 no modo clássico) | `AgGPS/Prescriptions` | livres | milhares de sementes/ha | 60.000 sementes/ha é escrito como 60. |
| Trimble Precision-IQ | GFX-350/750/1060/1260, TMX-2050, XCN-750/1050/1060/1260 | `AgData/Prescriptions` | livres | milhares de sementes/ha | Requer a licença de prescrições. |
| Precision Planting | 20\|20 SeedSense Gen 1/2/3 | `SendTo2020` | `DOSISP` (semente) e `AUX3` (outro produto) | sementes/ha, inteiras | Sem `.prj`. Nome de até 63 caracteres. |
| Stara | Topper 4500 / 5500 VT / 6500 | `Datos/Mapas` (`Dados/Mapas` em português) | uma só, `DOSISP`: um arquivo por produto | sementes/m | — |
| Leaf Agrotronics (Crucianelli) | Map 7 VRT / Orizon (2.6.2 ou posterior) | raiz | livres | sementes/m | O nome não pode ter ñ, acentos, pontos nem vírgulas. |
| ControlAgro (SIID) | CAS 5100 / 5100T | raiz | livres | sementes/m | Nome de até 8 caracteres. |
| Abelardo Cuffia (Agrotax) | AG9500 Pro / AG9000 | raiz do cartão SD | fixas por posição: `ferti1`, `ferti2`, `siembra` (as não usadas vão com 0) | sementes a cada 10 m | `.SHP`, `.SHX`, `.DBF` com nome 8.3, sem `.PRJ`. Até 50 zonas e 64 KB. |
| Abelardo Cuffia (Agrotax) | AGFusion | raiz | fixas por posição: `FertL`, `FertC`, `Semillas` | sementes a cada 10 m | Igual ao AG9500; até 100 zonas e 250 KB. |
| Müller Elektronik | TOUCH800 / TOUCH1200 (ISOBUS-TC) | `SHP` | livres | a da prescrição | Em versões mais antigas a pasta era `GIS`. |
| Müller Elektronik | BASIC-Terminal / COMFORT / SMART430 / SMART570 (TRACK-Leader) | `ApplicationMaps` | uma só, `DOSISP`: um arquivo por produto | a da prescrição | — |
| ARAG | Bravo 400S / Delta 80 / Delta70t / Delta80t | `maps` | livres | a da prescrição | Os ISOBUS requerem a licença de Task Controller. |
| Raven | Envizio Pro | `ePro/WorkOrders/rxMaps` | livres | a da prescrição | — |
| Raven | Viper Pro / Viper 4 / 4+ | `RxMaps` | livres | a da prescrição | Nome de até 50 caracteres. |
| Topcon | X25 / X30 / X35 (Horizon) | `VRC` | livres | a da prescrição | — |
| Plantium | SBox 7 / SBox 11 | `Prescripciones` | livres | sementes/m | O nome não pode ter pontos. |
| Bosch | V700 / VA | raiz | livres | sementes/ha | — |
| Hexagon | Ti5 / Ti7 / Ti10 | raiz | livres | a da prescrição | Importar como "Mapa de recomendação". |
| Ag Leader | Integra / Versa / Compass / InCommand / InSight / Edge | `Rx` | livres | a da prescrição | — |
| Case IH / New Holland | AFS Pro 1200 / IntelliView 12 | `Shapefile` | livres | a da prescrição | — |
| Microelect | Siembra ME-324T / Siembra Pro ME-350S | raiz | livres | sementes/m | — |

## Monitores com formato próprio

Os monitores que não leem shapefile recebem a prescrição no seu formato
próprio, gravado pelo BonConverter sem passar pelo software da marca. Esses
mesmos formatos podem ser lidos, para passar uma prescrição de um monitor
para outro.

| Monitor | Modelos | Arquivo | Semente em | Observações |
|---|---|---|---|---|
| Verion | Vcom 7.0 / 10.0 | pasta do talhão com `product1..4` `.map/.dat/.bmp` | sementes a cada 10 m | Grade de cerca de 11 × 9 m, como o Agromapas 4.0. |
| ControlAgro (SIID) | CAS 4500 (v1.15, EX e anteriores à 1.15) | `.sfv` na raiz do cartão SD | sementes/m | Até 2 dosadores de semente e 2 de fertilizante; se passar do limite de tamanho, as bordas são simplificadas. |
| Case IH / New Holland | AFS Pro 600 / IntelliView III (e Pro 700 / IntelliView IV com firmware anterior à v32) | pasta `.cn1` (cartão Voyager 2) | sementes/ha | Até 499 polígonos; os buracos são ligados ao contorno por uma ponte de largura zero. |
| TIM (e Agrometal) | CS-Oro Color GPS / CS-Oro Max / TS-Oro Droid | `.srm` na raiz do cartão | sementes a cada 10 m | Grade de 0,1″ (≈ 3 m); as doses são guardadas em degraus. |
| D&E | Terra 5200, Nitro 7200, Aqua 6200 | `.pre` na raiz do Compact Flash | milhares de sementes/ha | Grade da largura da bitola; doses inteiras. |
| ISOBUS (ISOXML) | AGCO C3000, AFS Pro 700, Kuhn CCI e outros terminais ISOBUS | pasta `TASKDATA` (ou o seu `.zip`) | sementes/ha | Grade tipo 1 ou 2, ou polígonos; versão 3 ou 4. |

Ainda não suportados: CAS 4800, John Deere `.fdShape` e Ag Leader `.irx`.

## Antes de usar uma prescrição

O recurso está em beta porque nem todos os perfis foram testados ainda em um
equipamento real. **Sempre confira a prescrição no monitor antes de
trabalhar com ela.** Se um perfil não funcionar no seu equipamento,
[abra uma issue](https://github.com/marianobonelli/BonConverter/issues)
dizendo qual monitor, modelo e firmware, e o que o monitor fez com o arquivo.
