# Registros de trabalho: formatos e colunas de saída

[← Voltar ao README](../README.pt.md) · [English](log-formats.md) · [Español](log-formats.es.md) · **Português**

O que o BonConverter lê dos registros de trabalho de cada monitor e o que vai
para o shapefile.

- [Regras gerais](#regras-gerais)
- [Verion (Vcom 7.0 / 10.0)](#verion-vcom-70--100)
- [TIM (CS-Oro)](#tim-cs-oro)
- [ControlAgro (CAS 4500 / 4800 / 5100)](#controlagro-cas-4500--4800--5100)
- [Leaf Agrotronics (Map 7 / Orizon)](#leaf-agrotronics-map-7--orizon)
- [Microelect talhões (Siembra / Máster)](#microelect-talhões-siembra--máster)
- [Microelect `.kml` aéreo (ME-950S)](#microelect-kml-aéreo-me-950s)
- [Raven (CR7 / CR12+)](#raven-cr7--cr12)

## Regras gerais

| Formato | Origem | Geometria |
|---|---|---|
| Verion (`WorkReg.txt`) | Vcom 7.0/10.0 (o que o Agromapas lê) | Pontos |
| TIM (`.gbd`) | Monitores CS-Oro (o que o proMAP-Siembra lê) | Pontos |
| ControlAgro (`LOG.CSV`) | CAS 4500 / 4800 / 5100 (o que o MHS lê) | Pontos |
| Leaf Agrotronics (`.log`) | Map 7 / Orizon (o que o LeafView+ lê) | Pontos |
| Microelect talhões (`Descripcion.txt` + `L0.txt`) | Siembra / Máster | Pontos |
| Microelect `.kml` aéreo | ME-950S | Polígonos |
| Raven (`.jdp`) | Consoles CR7/CR12 (o que é enviado ao Slingshot) | Polígonos (uma camada por produto) + linhas de guia |

**Nomes dos arquivos.** Cada shapefile recebe o nome
`<talhão ou arquivo>_<operação>_<formato>.shp` (por exemplo
`Lote 3_siembra_tim_gbd.shp`). Cada shapefile inclui
`.shp`/`.shx`/`.dbf`/`.prj` em WGS84.

**Nomes de colunas em espanhol.** Os nomes das colunas e a palavra da
operação (`siembra` = plantio, `labor` = operação, `aplicacion` = aplicação)
ficam em espanhol, como os monitores e as ferramentas que leem esses arquivos
esperam.

**Unificado por formato.** Neste modo é adicionada uma coluna `FUENTE`
(origem), com o talhão de onde veio cada elemento.

**Datas e fusos horários.** As datas são gravadas como `dd/mm/aaaa hh:mm:ss`,
no horário local, salvo indicação em contrário. TIM e Raven gravam a data e a
hora em UTC: o BonConverter converte para o horário local do lugar onde está
o talhão, com base nas coordenadas (um talhão em Córdoba sai no horário
argentino mesmo que seja convertido em outro país), com o horário de verão
que aquela região tinha naquela data. Os limites e as regras dos fusos
horários vêm embutidos no executável, então não é preciso internet. Se o
arquivo não tiver nenhuma coordenada válida, é usado o fuso horário do
computador. Os outros monitores já gravam no horário local e são exportados
como estão.

**Arquivos que não podem ser convertidos.** Cada arquivo detectado é validado
durante a busca. Os arquivos de um monitor conhecido que não têm dados (um
`WorkReg.txt` vazio, um `.jdp` exportado sem a operação, ...) aparecem à
parte, com o motivo e o que fazer.

## Verion (Vcom 7.0 / 10.0)

- **Lê:** `WorkReg.txt` (texto, um por pasta de talhão; as linhas de
  trabalho `WK` e `SP`) e o `machine.cfg` da mesma pasta.
- **Gera:** pontos, `<pasta>_labor_verion_workreg.shp` ("labor" porque
  plantadeiras e adubadoras usam o mesmo formato).

| Coluna | O que é | Unidade |
|---|---|---|
| `FECHA_HORA` | Data e hora do ponto | dd/mm/aaaa hh:mm:ss (24 h) |
| `VELOCIDAD` | Velocidade de deslocamento | km/h |
| `ALTURA` | Altitude do GPS | m |
| `HDOP` | Precisão horizontal do GPS (quanto menor, melhor) | — |
| `P1_DT` | Dose teórica (alvo) do produto 1 | kg/ha |
| `P1_DR` | Dose real do produto 1 | kg/ha |
| `ANCHO` | Largura de aplicação (`AnchoAplicacion` do `machine.cfg`) | m |

As colunas entre `FECHA_HORA` e `ANCHO` vêm do cabeçalho do arquivo, sem a
unidade entre colchetes: se o equipamento gravar outras (um segundo produto,
`P2-DT[...]`), elas aparecem do mesmo jeito.

**Não é exportado:** as linhas `ST` (início de passada), `TR` (trânsito),
`AL` (alarmes), `AO` (atuador no limite) e `OP` (eventos do operador) e, dos
outros arquivos da pasta (`Total.ini`, mapa de prescrição, guia), tudo
exceto a largura.

## TIM (CS-Oro)

- **Lê:** `.gbd` (binário, um por talhão).
- **Gera:** pontos, `<arquivo>_siembra_tim_gbd.shp`.

| Coluna | O que é | Unidade |
|---|---|---|
| `DENSIDAD` | Densidade de plantio | plantas/m |
| `VELOCIDAD` | Velocidade de deslocamento | km/h |
| `FECHA_HORA` | Data e hora (gravadas em UTC; escritas no horário local do talhão) | dd/mm/aaaa hh:mm:ss |

**Não é exportado:** os bytes do registro cujo significado não está
confirmado (provavelmente incluindo a densidade alvo e indicadores de
estado) e, no formato mais novo, as posições a 5 Hz.

## ControlAgro (CAS 4500 / 4800 / 5100)

- **Lê:** os arquivos `.CSV` diários do CAS (`AAAAMMDD.CSV`, na pasta com o
  número de série do equipamento); só os relatórios de plantio (`SIE.*`).
- **Gera:** pontos, `<pasta>_siembra_controlagro_csv.shp`, com as mesmas
  colunas e nomes do shapefile "Reportes de siembra" (relatórios de plantio)
  do MHS. As colunas de plantio (de `MS` em diante) ficam vazias nos
  relatórios de início e de parada.

| Coluna | O que é | Unidade |
|---|---|---|
| `#SIID_ID#` | Identificador único do ponto (como o MHS grava) | — |
| `#DATETIME#` | Data e hora em ticks do .NET (como o MHS grava) | — |
| `FECHA_HORA` | Data e hora do ponto | dd/mm/aaaa hh:mm:ss |
| `LAT`, `LONG` | Latitude e longitude | graus |
| `C_GPS` | Rumo do GPS | graus |
| `S_GPS` | Satélites | — |
| `A_GPS` | Idade do sinal GPS | h:mm:ss |
| `VEL_TRAC` | Velocidade do trator | km/h |
| `DIST_R_TR` | Distância percorrida pelo trator (acumulada) | km |
| `RPM_TRAC` | RPM do motor | rpm |
| `COMB_TRAC` | Consumo de combustível | l/100 km |
| `V_BAT` | Tensão da bateria | V |
| `MARCH_TRAC` | Tempo em funcionamento | h:mm:ss |
| `LOT` | Número do talhão no monitor | — |
| `REPORT` | Tipo de relatório: `SIE.IS` informação, `SIE.IN` início, `SIE.OU` parada do plantio | — |
| `DESCRIPTI` | `INFO.SIE` nos relatórios de informação | — |
| `MS` | Modo de plantio: `SG` semente graúda, `SF` semente miúda, `+F` com fertilizante | — |
| `AS` | Largura de plantio | m |
| `SSA` | Linhas de semente ativas | — |
| `SFA` | Linhas de fertilizante ativas | — |
| `VS` | Velocidade de plantio | km/h |
| `VP` | Velocidade média de plantio | km/h |
| `HH` | Capacidade operacional | ha/h |
| `DS` | Densidade de plantio | milhares de sementes/ha (graúda) ou kg/ha (miúda) |
| `DI` | Distribuição de sementes (graúda) | sementes/m |
| `SE` | Espaçamento entre sementes (graúda) | cm |
| `DF` | Dose de fertilizante | kg/ha |
| `TP` | Tempo parcial de plantio | h:mm:ss |
| `RS1`–`RS4` | RPM do eixo de cada dosador de sementes | rpm |
| `RF1`–`RF4` | RPM do eixo de cada dosador de fertilizante | rpm |
| `RT` | RPM da turbina | rpm |

**Não é exportado:** os relatórios que não são de plantio (alarmes `AL.*`
por linha com posição e duração, eventos do mapa de taxa variável `GIS.SFV`,
o resumo do talhão `LOT.IS` com a dose configurada, liga/desliga) e o
modelo/firmware/número de série da primeira linha do arquivo.

## Leaf Agrotronics (Map 7 / Orizon)

- **Lê:** os arquivos `.log` da pasta do talhão (o mestre `<Talhão>.log` e
  as sessões `loteNNN_NNNN.log`), unidos e ordenados por hora.
- **Gera:** pontos, `<pasta>_siembra_leaf_agrotronics_log.shp`.

| Coluna | O que é | Unidade |
|---|---|---|
| `X`, `Y` | Longitude e latitude | graus |
| `VELOCIDAD` | Velocidade de deslocamento | km/h |
| `DENSIDAD` | Densidade de plantio | sementes/m |
| `ALTITUD` | Altitude | m |
| `ANCHO` | Largura de trabalho (calculada: ha/h × 10 ÷ km/h do bloco) | m |
| `FECHA_HORA` | Data e hora (cada ponto 3 s depois do anterior no bloco) | dd/mm/aaaa hh:mm:ss |

**Não é exportado:** os eventos de alarme por sensor (os tipos não estão
confirmados), os agregados de cada bloco (ha/h, ha) e o nome e o número do
talhão no cabeçalho.

## Microelect talhões (Siembra / Máster)

- **Lê:** a pasta do talhão, com `Descripcion.txt` (cabeçalho), `L0.txt`
  (dados) e `Info.txt` (data e o que cada saída distribui).
- **Gera:** pontos, `<pasta>_siembra_microelect_lotes.shp`. As colunas vêm
  do `Descripcion.txt` (cortadas em 10 caracteres); estas são as dos
  equipamentos vistos até agora. O fabricante não documenta as unidades das
  doses: elas dependem de como o equipamento está configurado.

| Coluna | O que é | Unidade |
|---|---|---|
| `Latitud`, `Longitud` | Posição | graus |
| `Ancho Izq`, `Ancho Der` | Largura de trabalho de cada lado | m (provavelmente) |
| `CABECERA` | 1 = cabeceira ou fim de passada, 0 = passada normal | — |
| `Velocidad` | Velocidade de deslocamento | km/h |
| `Dosis S1`–`Dosis S4` | Dose real de cada saída | a do equipamento |
| `SAL_S1`–`SAL_S4` | O que cada saída distribui segundo o `Info.txt`: `SIEMBRA` (semente), `FERT1`, `FERT2` (vazio se não for usada) | — |
| `Dosis S1 T`–`Dosis S4 T` | Dose alvo de cada saída | a do equipamento |
| `FECHA_HORA` | Data (do `Info.txt`) e hora do ponto; só a hora se o equipamento não gravou a data | dd/mm/aaaa hh:mm:ss |
| `CORR_ANT_X/Y/V/H` | Deslocamento da antena (configuração) | — |
| `REND_INST`, `REND_ACUM` | Produtividade instantânea e acumulada de forragem (vazias no plantio) | — |
| `SIEMBRA_1`–`SIEMBRA_15` | Contador de cada linha ("Semilla Metros/Parcela") | sementes/m (segundo o cabeçalho) |
| `PROM_SIEMB` | Média das linhas que tiveram dados | a dos contadores |
| `Target Sie` | Alvo de plantio | a do equipamento |
| `Promedio S` | Média de plantio calculada pelo equipamento | a do equipamento |
| `Apertura S` | Abertura do sensor de forragem (−1 = sem dado) | pulsos |
| `Factor Cal`, `Offset`, `IndiceOffs` | Calibração | — |
| `PULV_REAL`, `PULV_OBJ` | Pulverização real e alvo | a do equipamento |

**Não é exportado:** do `Info.txt`, os hectares, a % de economia, os
comentários e as toneladas; as linhas AB do `PtoAB.txt`.

## Microelect `.kml` aéreo (ME-950S)

- **Lê:** o `.kml` que o equipamento grava (uma célula por elemento).
- **Gera:** polígonos, `<arquivo>_aplicacion_microelect_kml_aereo.shp`.

| Coluna | O que é | Unidade |
|---|---|---|
| `DOSIS_S1`–`DOSIS_S4` | Dose de cada saída (o arquivo não diz a unidade) | a do equipamento |
| `REND_INST` | Produtividade instantânea de forragem (−1 = sem dado) | kg/ha |
| `ACUM_FJE` | Forragem acumulada (−1 = sem dado) | kg |
| `VELOCIDAD` | Velocidade de deslocamento | km/h |
| `HORA` | Hora da célula (o arquivo não tem data) | hh:mm |
| `COLOR` | Estilo da célula no KML | — |

**Não é exportado:** a altitude (sempre 10), a hora de início e de fim com
segundos, o modelo/firmware e as cores dos estilos.

## Raven (CR7 / CR12+)

- **Lê:** o `.jdp` da pasta `jobs` do console (um zip com `job.json`, o
  binário `.jdf` da operação e `field.json`).
- **Gera:** um shapefile de polígonos por produto,
  `<operação> - <produto> (<unidade>)_siembra_raven_jdp.shp` (um polígono
  por seção que estava ligada em cada registro), e outro com as linhas de
  guia.

Um `.jdp` gera várias camadas, como a exportação do Slingshot: uma camada de
polígonos por produto da operação (por exemplo semente e fertilizante) e
outra com as linhas de guia. Cada uma aparece separada entre os formatos
detectados, e no modo "Unificado por formato" cada camada vai para o seu
próprio shapefile (por exemplo, a plantadeira de todas as operações em um e
a adubadora em outro). Se um `.jdp` não puder ser convertido (por exemplo, o
console o exportou sem os dados da operação), ele continua aparecendo na
lista e, ao convertê-lo, o motivo e o que fazer são explicados.

| Coluna | O que é | Unidade |
|---|---|---|
| `SECCION` | Número da seção (linha ou seção da barra) | — |
| `DOSIS_REAL` | Dose aplicada naquela seção | a de `UNIDAD` |
| `DOSIS_OBJ` | Dose alvo (da prescrição ou manual) | a de `UNIDAD` |
| `VELOCIDAD` | Velocidade de deslocamento | km/h |
| `ELEVACION` | Elevação do GPS | m |
| `RUMBO` | Rumo (0 = norte, sentido horário) | graus |
| `FECHA_HORA` | Data e hora (gravadas em UTC; escritas no horário local do talhão) | dd/mm/aaaa hh:mm:ss |
| `PRODUCTO` | Nome do produto no console | — |
| `UNIDAD` | Unidade da dose: `kg/ha`, `miles sem/ha` (milhares de sementes/ha)… | — |
| `LOTE` | Nome do talhão no console | — |

As linhas de guia têm uma única coluna, `ANCHO` (largura da passada, m).

**Não é exportado:** os totais da operação, o id do mapa de prescrição e se
a dose veio de um mapa ou foi manual, o trajeto GPS completo, as linhas de
guia exceto a largura, e a configuração do implemento. Se um `.jdp` tiver
canais de sensores ou blocos desconhecidos, a conversão avisa.
