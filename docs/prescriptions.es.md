# Prescripciones (beta)

[← Volver al README](../README.es.md) · [English](prescriptions.md) · **Español** · [Português](prescriptions.pt.md)

Cómo BonConverter convierte un mapa de prescripción en los archivos que lee
cada monitor.

- [Entrada](#entrada)
- [Bordes: suavizado y área mínima](#bordes-suavizado-y-área-mínima)
- [Salida](#salida)
- [Monitores que leen shapefile](#monitores-que-leen-shapefile)
- [Monitores con formato propio](#monitores-con-formato-propio)
- [Antes de usar una prescripción](#antes-de-usar-una-prescripción)

![La pestaña Prescripciones](images/prescriptions.png)

## Entrada

- **Un mapa de prescripción:** cualquier shapefile o GeoJSON de polígonos,
  suelto o en un `.zip`, con al menos una columna numérica de dosis. Las
  columnas de dosis se reconocen por el nombre, o se eligen a mano.
- **Una prescripción hecha para otro monitor**, para pasarla de uno a otro:
  ControlAgro `.sfv`, TIM `.srm`, D&E `.pre`, Verion Vcom
  (`productN.map/.dat`), ISOXML (`TASKDATA.XML`, la carpeta `TASKDATA` o su
  `.zip`) y la tarjeta `.cn1` de Case IH / New Holland (la carpeta o un
  archivo de adentro). Cada producto del archivo queda como una columna de
  dosis con su insumo y unidad. Los formatos de grilla (Vcom, `.srm`, `.pre`,
  ISOXML en grilla) se vuelven polígonos juntando las celdas de igual dosis.

**Coordenadas.** Si el mapa está en UTM o en las fajas Gauss-Krüger de
Argentina (POSGAR 2007/98/94 o Campo Inchauspe) se pasa a WGS84.

**Nombres de columna recortados.** El shapefile recorta los nombres de
columna a 10 caracteres, y GDAL desambigua los repetidos corridos en uno
("Dosis Prescrita 2" queda `Dosis Pr_1`): BonConverter los reconstruye por
orden para no confundir una dosis con otra.

## Bordes: suavizado y área mínima

Los mapas hechos con píxeles tienen los bordes en escalera, y las
prescripciones en grilla vuelven igual. **Suavizar bordes** los redondea, y
las zonas siguen encajando entre sí:

| Original | Suavizado (10 m) | Suavizado (10 m) + área mínima (400 m²) |
|:---:|:---:|:---:|
| ![Píxeles originales de 10 m](images/rx-original.png) | ![Bordes suavizados](images/rx-smoothed.png) | ![Bordes suavizados con área mínima](images/rx-min-area.png) |

<sub>Mapa sintético de 4 zonas de dosis sobre píxeles de 10 m.</sub>

- **Suavizar bordes** (metros): cada borde entre dos zonas se suaviza una
  sola vez y lo usan las dos, así que no quedan huecos ni superposiciones.
  Pasa por el medio de los escalones de los píxeles, para que cambie de dosis
  la menor superficie posible. Probá de 3 a 5 veces el tamaño del píxel del
  mapa.
- **Área mínima** (m², hasta 1 ha): antes de suavizar, las manchas más chicas
  que eso (píxeles sueltos, manchitas) se suman a la zona vecina con la que
  comparten más borde. Esas manchitas traban los bordes en cada esquina donde se
  juntan tres o cuatro zonas; sin ellas, los bordes entre las zonas grandes
  salen redondos. Con 2 a 4 píxeles se va el ruido; con valores más grandes
  también se pierde detalle real. Funciona aunque no se suavice.
- **Bordes rectos** simplifica cada borde en vez de suavizarlo.
- **Reducir vértices** deja solo los vértices que necesita la curva, para los
  monitores con tope de tamaño de archivo (al simplificar siempre se
  reducen).
- **Suavizar contorno y huecos:** el contorno del lote y los huecos sin dosis
  quedan como están, salvo que esto esté activado. Donde el lote roza el
  contorno de otro dibujado aparte, solo queda igual el tramo del roce.

El mapa muestra el resultado en vivo, con el borde original punteado encima,
y cuánta superficie cambia de dosis.

## Salida

- la **carpeta** que busca el monitor (`Rx`, `AgGPS/Prescriptions`,
  `SendTo2020`, `Datos/Mapas`, ...) y un **nombre de archivo** que respete
  sus reglas (8.3 en Agrotax, sin puntos en Plantium, ...);
- las **columnas** que lee (libres, fijas por posición como Agrotax, o una
  sola `DOSISP` con un archivo por producto como Stara);
- la **unidad** de la semilla (semillas/ha, miles/ha, por metro lineal o cada
  10 m, con la distancia entre surcos) y el redondeo que acepta;
- polígonos de una sola parte, en WGS84.

Antes de escribir muestra cómo va a quedar (dosis convertidas con su
superficie, cantidad de polígonos, tamaño) y avisa si se pasa de los límites
del monitor. Cada perfil trae, además, los pasos para cargar el mapa en el
monitor: la app los muestra al elegirlo. Los requisitos de cada monitor están
reunidos en [`src-tauri/src/rx/profiles.rs`](../src-tauri/src/rx/profiles.rs).

## Monitores que leen shapefile

Todos reciben un shapefile WGS84 (`.shp`, `.shx`, `.dbf` y `.prj`, salvo
donde se indica). "Columnas libres" quiere decir una columna por producto,
`SEMILLA` y `FERTI` (`FERTI2`… si hay más), y la columna se elige en el
monitor. La semilla se convierte a la unidad que pide cada monitor; para
pasarla a semillas por metro hace falta la distancia entre surcos. El
fertilizante y el resto de los productos pasan tal cual (kg/ha, l/ha).

| Monitor | Modelos | Carpeta en el pendrive | Columnas | Semilla en | Notas |
|---|---|---|---|---|---|
| Genérico | Cualquier monitor que lea shapefile | raíz | libres | la de la prescripción | Nombre de hasta 20 caracteres, sin espacios ni tildes. |
| John Deere | GreenStar 2 (2600), GreenStar 3 (2630), Gen 4 (4600/4200/4640/4240), G5 | `Rx` | libres | la de la prescripción | La columna y la unidad se eligen al importar. Pendrive de 32 GB o menos. |
| Trimble clásico | EZ-Guide 500, CFX-750/FM-750, FmX/FM-1000 (y TMX-2050/XCN-2050 en modo clásico) | `AgGPS/Prescriptions` | libres | miles de semillas/ha | 60.000 semillas/ha se escribe 60. |
| Trimble Precision-IQ | GFX-350/750/1060/1260, TMX-2050, XCN-750/1050/1060/1260 | `AgData/Prescriptions` | libres | miles de semillas/ha | Requiere la licencia de prescripciones. |
| Precision Planting | 20\|20 SeedSense Gen 1/2/3 | `SendTo2020` | `DOSISP` (semilla) y `AUX3` (otro producto) | semillas/ha, enteras | Sin `.prj`. Nombre de hasta 63 caracteres. |
| Stara | Topper 4500 / 5500 VT / 6500 | `Datos/Mapas` (`Dados/Mapas` en portugués) | una sola, `DOSISP`: un archivo por producto | semillas/m | — |
| Leaf Agrotronics (Crucianelli) | Map 7 VRT / Orizon (2.6.2 o superior) | raíz | libres | semillas/m | El nombre no puede tener ñ, tildes, puntos ni comas. |
| ControlAgro (SIID) | CAS 5100 / 5100T | raíz | libres | semillas/m | Nombre de hasta 8 caracteres. |
| Abelardo Cuffia (Agrotax) | AG9500 Pro / AG9000 | raíz de la tarjeta SD | fijas por posición: `ferti1`, `ferti2`, `siembra` (las que no se usan, en 0) | semillas cada 10 m | `.SHP`, `.SHX`, `.DBF` con nombre 8.3, sin `.PRJ`. Hasta 50 zonas y 64 KB. |
| Abelardo Cuffia (Agrotax) | AGFusion | raíz | fijas por posición: `FertL`, `FertC`, `Semillas` | semillas cada 10 m | Igual que el AG9500; hasta 100 zonas y 250 KB. |
| Müller Elektronik | TOUCH800 / TOUCH1200 (ISOBUS-TC) | `SHP` | libres | la de la prescripción | En versiones anteriores la carpeta era `GIS`. |
| Müller Elektronik | BASIC-Terminal / COMFORT / SMART430 / SMART570 (TRACK-Leader) | `ApplicationMaps` | una sola, `DOSISP`: un archivo por producto | la de la prescripción | — |
| ARAG | Bravo 400S / Delta 80 / Delta70t / Delta80t | `maps` | libres | la de la prescripción | Los ISOBUS requieren la licencia de Task Controller. |
| Raven | Envizio Pro | `ePro/WorkOrders/rxMaps` | libres | la de la prescripción | — |
| Raven | Viper Pro / Viper 4 / 4+ | `RxMaps` | libres | la de la prescripción | Nombre de hasta 50 caracteres. |
| Topcon | X25 / X30 / X35 (Horizon) | `VRC` | libres | la de la prescripción | — |
| Plantium | SBox 7 / SBox 11 | `Prescripciones` | libres | semillas/m | El nombre no puede tener puntos. |
| Bosch | V700 / VA | raíz | libres | semillas/ha | — |
| Hexagon | Ti5 / Ti7 / Ti10 | raíz | libres | la de la prescripción | Importar como "Mapa de recomendación". |
| Ag Leader | Integra / Versa / Compass / InCommand / InSight / Edge | `Rx` | libres | la de la prescripción | — |
| Case IH / New Holland | AFS Pro 1200 / IntelliView 12 | `Shapefile` | libres | la de la prescripción | — |
| Microelect | Siembra ME-324T / Siembra Pro ME-350S | raíz | libres | semillas/m | — |

## Monitores con formato propio

Los monitores que no leen shapefile reciben la prescripción en su formato
propio, escrito por BonConverter sin pasar por el programa de la marca. Esos
mismos formatos se pueden leer, para pasar una prescripción de un monitor a
otro.

| Monitor | Modelos | Archivo | Semilla en | Notas |
|---|---|---|---|---|
| Verion | Vcom 7.0 / 10.0 | carpeta del lote con `product1..4` `.map/.dat/.bmp` | semillas cada 10 m | Grilla de unos 11 × 9 m, como Agromapas 4.0. |
| ControlAgro (SIID) | CAS 4500 (v1.15, EX y menor a 1.15) | `.sfv` en la raíz de la tarjeta SD | semillas/m | Hasta 2 trenes de siembra y 2 de fertilizante; si se pasa del tope de tamaño, simplifica los bordes. |
| Case IH / New Holland | AFS Pro 600 / IntelliView III (y Pro 700 / IntelliView IV con firmware anterior a v32) | carpeta `.cn1` (tarjeta Voyager 2) | semillas/ha | Hasta 499 polígonos; los huecos van unidos al borde con un puente de ancho cero. |
| TIM (y Agrometal) | CS-Oro Color GPS / CS-Oro Max / TS-Oro Droid | `.srm` en la raíz de la tarjeta | semillas cada 10 m | Grilla de 0,1″ (≈ 3 m); la dosis se guarda en escalones. |
| D&E | Terra 5200, Nitro 7200, Aqua 6200 | `.pre` en la raíz de la Compact Flash | miles de semillas/ha | Grilla del ancho de la trocha; dosis enteras. |
| ISOBUS (ISOXML) | AGCO C3000, AFS Pro 700, Kuhn CCI y otras terminales ISOBUS | carpeta `TASKDATA` (o su `.zip`) | semillas/ha | Grilla tipo 1 o 2, o polígonos; versión 3 o 4. |

Todavía no están soportados: CAS 4800, John Deere `.fdShape` y Ag Leader
`.irx`.

## Antes de usar una prescripción

La función está en beta porque todavía no se probó cada perfil en un equipo
real. **Revisá siempre la prescripción en el monitor antes de trabajar con
ella.** Si un perfil no funciona en tu equipo,
[abrí un issue](https://github.com/marianobonelli/BonConverter/issues)
diciendo qué monitor, modelo y firmware, y qué hizo el monitor con el
archivo.
