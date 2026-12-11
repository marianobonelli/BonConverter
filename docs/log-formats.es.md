# Registros de trabajo: formatos y columnas de salida

[← Volver al README](../README.es.md) · [English](log-formats.md) · **Español** · [Português](log-formats.pt.md)

Qué lee BonConverter de los registros de trabajo de cada monitor, y qué queda
en el shapefile.

- [Reglas generales](#reglas-generales)
- [Verion (Vcom 7.0 / 10.0)](#verion-vcom-70--100)
- [TIM (CS-Oro)](#tim-cs-oro)
- [ControlAgro (CAS 4500 / 4800 / 5100)](#controlagro-cas-4500--4800--5100)
- [Leaf Agrotronics (Map 7 / Orizon)](#leaf-agrotronics-map-7--orizon)
- [Microelect lotes (Siembra / Máster)](#microelect-lotes-siembra--máster)
- [Microelect `.kml` aéreo (ME-950S)](#microelect-kml-aéreo-me-950s)
- [Raven (CR7 / CR12+)](#raven-cr7--cr12)

## Reglas generales

| Formato | Origen | Geometría |
|---|---|---|
| Verion (`WorkReg.txt`) | Vcom 7.0/10.0 (el que lee Agromapas) | Puntos |
| TIM (`.gbd`) | Monitores CS-Oro (el que lee proMAP-Siembra) | Puntos |
| ControlAgro (`LOG.CSV`) | CAS 4500 / 4800 / 5100 (el que lee MHS) | Puntos |
| Leaf Agrotronics (`.log`) | Map 7 / Orizon (el que lee LeafView+) | Puntos |
| Microelect lotes (`Descripcion.txt` + `L0.txt`) | Siembra / Máster | Puntos |
| Microelect `.kml` aéreo | ME-950S | Polígonos |
| Raven (`.jdp`) | Consolas CR7/CR12 (el que se sube a Slingshot) | Polígonos (una capa por producto) + líneas de guía |

**Nombres de archivo.** Cada shape sale con el nombre
`<lote o archivo>_<labor>_<formato>.shp` (por ejemplo
`Lote 3_siembra_tim_gbd.shp`). Cada shapefile incluye
`.shp`/`.shx`/`.dbf`/`.prj` en WGS84.

**Nombres de columna en español.** Los nombres de columna y la palabra de la
labor (`siembra`, `labor`, `aplicacion`) quedan en español, como los esperan
los monitores y las herramientas que leen estos archivos.

**Unificado por formato.** En este modo se agrega la columna `FUENTE`, con el
lote del que salió cada elemento.

**Fechas y zonas horarias.** Las fechas van como `dd/mm/aaaa hh:mm:ss`, en
hora local, salvo donde se indica. TIM y Raven graban la fecha y hora en UTC:
BonConverter la pasa a la hora local del lugar donde está el lote, según sus
coordenadas (un lote de Córdoba sale en hora argentina aunque se convierta en
otro país), con el horario de verano que haya tenido esa zona en esa fecha.
Los límites y las reglas de las zonas horarias vienen dentro del ejecutable,
así que no hace falta internet. Si el archivo no trae ninguna coordenada
válida, se usa la zona horaria de la computadora. Los demás monitores ya
graban en hora local y se exportan tal cual.

**Archivos que no se pueden convertir.** Cada archivo detectado se valida al
buscar. Los que son de un monitor conocido pero no tienen datos (un
`WorkReg.txt` vacío, un `.jdp` exportado sin la labor, ...) se listan aparte
con el motivo y qué hacer.

## Verion (Vcom 7.0 / 10.0)

- **Lee:** `WorkReg.txt` (texto, uno por carpeta de lote; las filas de
  trabajo `WK` y `SP`) y el `machine.cfg` de la misma carpeta.
- **Entrega:** puntos, `<carpeta>_labor_verion_workreg.shp` ("labor" porque
  el mismo formato lo usan sembradoras y fertilizadoras).

| Columna | Qué es | Unidad |
|---|---|---|
| `FECHA_HORA` | Fecha y hora del punto | dd/mm/aaaa hh:mm:ss (24 h) |
| `VELOCIDAD` | Velocidad de avance | km/h |
| `ALTURA` | Altura del GPS | m |
| `HDOP` | Precisión horizontal del GPS (menos es mejor) | — |
| `P1_DT` | Dosis teórica (objetivo) del producto 1 | kg/ha |
| `P1_DR` | Dosis real del producto 1 | kg/ha |
| `ANCHO` | Ancho de aplicación (`AnchoAplicacion` del `machine.cfg`) | m |

Las columnas entre `FECHA_HORA` y `ANCHO` salen del encabezado del archivo,
sin la unidad entre corchetes: si el equipo graba otras (un segundo
producto, `P2-DT[...]`) aparecen con el mismo criterio.

**No se exporta:** las filas `ST` (inicio de pasada), `TR` (tránsito), `AL`
(alarmas), `AO` (actuador al límite) y `OP` (eventos del operador), y del
resto de los archivos de la carpeta (`Total.ini`, mapa de prescripción,
guía) todo salvo el ancho.

## TIM (CS-Oro)

- **Lee:** `.gbd` (binario, uno por lote).
- **Entrega:** puntos, `<archivo>_siembra_tim_gbd.shp`.

| Columna | Qué es | Unidad |
|---|---|---|
| `DENSIDAD` | Densidad de siembra | plantas/m |
| `VELOCIDAD` | Velocidad de avance | km/h |
| `FECHA_HORA` | Fecha y hora (el equipo graba UTC; sale en hora local del lote) | dd/mm/aaaa hh:mm:ss |

**No se exporta:** los bytes del registro sin significado confirmado (entre
ellos, probablemente, la densidad objetivo y banderas de estado) y, en el
formato nuevo, las posiciones a 5 Hz.

## ControlAgro (CAS 4500 / 4800 / 5100)

- **Lee:** los `.CSV` diarios del CAS (`AAAAMMDD.CSV`, en la carpeta con el
  número de serie del equipo); solo los reportes de siembra (`SIE.*`).
- **Entrega:** puntos, `<carpeta>_siembra_controlagro_csv.shp`, con las
  mismas columnas y nombres que el shape "Reportes de siembra" de MHS. Las
  columnas de siembra (de `MS` en adelante) van vacías en los reportes de
  inicio y detención.

| Columna | Qué es | Unidad |
|---|---|---|
| `#SIID_ID#` | Identificador único del punto (como lo escribe MHS) | — |
| `#DATETIME#` | Fecha y hora en ticks de .NET (como lo escribe MHS) | — |
| `FECHA_HORA` | Fecha y hora del punto | dd/mm/aaaa hh:mm:ss |
| `LAT`, `LONG` | Latitud y longitud | grados |
| `C_GPS` | Rumbo del GPS | grados |
| `S_GPS` | Satélites | — |
| `A_GPS` | Antigüedad del dato GPS | h:mm:ss |
| `VEL_TRAC` | Velocidad del tractor | km/h |
| `DIST_R_TR` | Distancia recorrida por el tractor (acumulada) | km |
| `RPM_TRAC` | RPM del motor | rpm |
| `COMB_TRAC` | Consumo de combustible | l/100 km |
| `V_BAT` | Tensión de la batería | V |
| `MARCH_TRAC` | Tiempo en marcha | h:mm:ss |
| `LOT` | Número de lote en el monitor | — |
| `REPORT` | Tipo de reporte: `SIE.IS` información, `SIE.IN` inicio, `SIE.OU` detención de siembra | — |
| `DESCRIPTI` | `INFO.SIE` en los reportes de información | — |
| `MS` | Modo de siembra: `SG` gruesa, `SF` fina, `+F` con fertilizante | — |
| `AS` | Ancho de siembra | m |
| `SSA` | Surcos de siembra activos | — |
| `SFA` | Surcos de fertilizante activos | — |
| `VS` | Velocidad de siembra | km/h |
| `VP` | Velocidad de siembra promedio | km/h |
| `HH` | Capacidad de trabajo | ha/h |
| `DS` | Densidad de siembra | miles de semillas/ha (gruesa) o kg/ha (fina) |
| `DI` | Distribución de siembra (gruesa) | semillas/m |
| `SE` | Separación entre semillas (gruesa) | cm |
| `DF` | Densidad de fertilizante | kg/ha |
| `TP` | Tiempo de siembra parcial | h:mm:ss |
| `RS1`–`RS4` | RPM del eje de cada tren de siembra | rpm |
| `RF1`–`RF4` | RPM del eje de cada tren de fertilizante | rpm |
| `RT` | RPM de la turbina | rpm |

**No se exporta:** los reportes que no son de siembra (alarmas `AL.*` por
surco con posición y duración, eventos del mapa variable `GIS.SFV`, resumen
del lote `LOT.IS` con la dosis configurada, encendido/apagado) y el
modelo/firmware/serie de la primera línea del archivo.

## Leaf Agrotronics (Map 7 / Orizon)

- **Lee:** los `.log` de la carpeta del lote (el maestro `<Lote>.log` y las
  sesiones `loteNNN_NNNN.log`), unidos y ordenados por hora.
- **Entrega:** puntos, `<carpeta>_siembra_leaf_agrotronics_log.shp`.

| Columna | Qué es | Unidad |
|---|---|---|
| `X`, `Y` | Longitud y latitud | grados |
| `VELOCIDAD` | Velocidad de avance | km/h |
| `DENSIDAD` | Densidad de siembra | semillas/m |
| `ALTITUD` | Altitud | m |
| `ANCHO` | Ancho de trabajo (calculado: ha/h × 10 ÷ km/h del bloque) | m |
| `FECHA_HORA` | Fecha y hora (cada punto, 3 s después del anterior en el bloque) | dd/mm/aaaa hh:mm:ss |

**No se exporta:** los eventos de alarma por sensor (los tipos no están
confirmados), los agregados de cada bloque (ha/h, ha) y el nombre y número
de lote del encabezado.

## Microelect lotes (Siembra / Máster)

- **Lee:** la carpeta del lote, con `Descripcion.txt` (encabezado),
  `L0.txt` (datos) e `Info.txt` (fecha y qué sale por cada salida).
- **Entrega:** puntos, `<carpeta>_siembra_microelect_lotes.shp`. Las
  columnas salen del `Descripcion.txt` (cortadas a 10 caracteres); estas
  son las de los equipos vistos hasta ahora. El fabricante no documenta las
  unidades de las dosis: dependen de cómo esté configurado el equipo.

| Columna | Qué es | Unidad |
|---|---|---|
| `Latitud`, `Longitud` | Posición | grados |
| `Ancho Izq`, `Ancho Der` | Ancho de trabajo a cada lado | m (probable) |
| `CABECERA` | 1 = cabecera o fin de pasada, 0 = pasada normal | — |
| `Velocidad` | Velocidad de avance | km/h |
| `Dosis S1`–`Dosis S4` | Dosis real de cada salida | la del equipo |
| `SAL_S1`–`SAL_S4` | Qué sale por cada salida según el `Info.txt`: `SIEMBRA`, `FERT1`, `FERT2` (vacío si no se usa) | — |
| `Dosis S1 T`–`Dosis S4 T` | Dosis objetivo de cada salida | la del equipo |
| `FECHA_HORA` | Fecha (del `Info.txt`) y hora del punto; solo la hora si el equipo no grabó la fecha | dd/mm/aaaa hh:mm:ss |
| `CORR_ANT_X/Y/V/H` | Corrimiento de la antena (configuración) | — |
| `REND_INST`, `REND_ACUM` | Rendimiento instantáneo y acumulado de forraje (vacíos en siembra) | — |
| `SIEMBRA_1`–`SIEMBRA_15` | Contador de cada cuerpo ("Semilla Metros/Parcela") | semillas/m (según el encabezado) |
| `PROM_SIEMB` | Promedio de los cuerpos que tuvieron datos | la de los contadores |
| `Target Sie` | Objetivo de siembra | la del equipo |
| `Promedio S` | Promedio de siembra calculado por el equipo | la del equipo |
| `Apertura S` | Apertura del sensor de forraje (−1 = sin dato) | pulsos |
| `Factor Cal`, `Offset`, `IndiceOffs` | Calibración | — |
| `PULV_REAL`, `PULV_OBJ` | Pulverización real y objetivo | la del equipo |

**No se exporta:** del `Info.txt`, las hectáreas, el % de ahorro, los
comentarios y las toneladas; las líneas AB de `PtoAB.txt`.

## Microelect `.kml` aéreo (ME-950S)

- **Lee:** el `.kml` que graba el equipo (una celda por elemento).
- **Entrega:** polígonos, `<archivo>_aplicacion_microelect_kml_aereo.shp`.

| Columna | Qué es | Unidad |
|---|---|---|
| `DOSIS_S1`–`DOSIS_S4` | Dosis de cada salida (el archivo no dice la unidad) | la del equipo |
| `REND_INST` | Rendimiento instantáneo de forraje (−1 = sin dato) | kg/ha |
| `ACUM_FJE` | Acumulado de forraje (−1 = sin dato) | kg |
| `VELOCIDAD` | Velocidad de avance | km/h |
| `HORA` | Hora de la celda (el archivo no trae fecha) | hh:mm |
| `COLOR` | Estilo de la celda en el KML | — |

**No se exporta:** la altitud (siempre 10), la hora de comienzo y fin con
segundos, el modelo/firmware y los colores de los estilos.

## Raven (CR7 / CR12+)

- **Lee:** el `.jdp` de la carpeta `jobs` de la consola (un zip con
  `job.json`, el binario `.jdf` de la labor y `field.json`).
- **Entrega:** un shape de polígonos por producto,
  `<trabajo> - <producto> (<unidad>)_siembra_raven_jdp.shp` (un polígono por
  sección encendida en cada registro), y otro de líneas de guía.

Un `.jdp` da varias capas, como la exportación de Slingshot: una de
polígonos por cada producto del trabajo (por ejemplo semilla y fertilizante)
y otra con las líneas de guía. Cada una aparece por separado en la lista de
formatos detectados, y en el modo "Unificado por formato" cada capa sale en
su propio shape (por ejemplo, la sembradora de todos los trabajos en uno y la
fertilizadora en otro). Si un `.jdp` no se puede convertir (por ejemplo, la
consola lo exportó sin los datos de la labor), aparece igual en la lista y al
convertirlo se explica el motivo y qué hacer.

| Columna | Qué es | Unidad |
|---|---|---|
| `SECCION` | Número de sección (surco o tramo de barra) | — |
| `DOSIS_REAL` | Dosis aplicada en esa sección | la de `UNIDAD` |
| `DOSIS_OBJ` | Dosis objetivo (de la prescripción o manual) | la de `UNIDAD` |
| `VELOCIDAD` | Velocidad de avance | km/h |
| `ELEVACION` | Elevación del GPS | m |
| `RUMBO` | Rumbo (0 = norte, en sentido horario) | grados |
| `FECHA_HORA` | Fecha y hora (el equipo graba UTC; sale en hora local del lote) | dd/mm/aaaa hh:mm:ss |
| `PRODUCTO` | Nombre del producto en la consola | — |
| `UNIDAD` | Unidad de las dosis: `kg/ha`, `miles sem/ha`… | — |
| `LOTE` | Nombre del lote en la consola | — |

Las líneas de guía tienen una sola columna, `ANCHO` (ancho de pasada, m).

**No se exporta:** los totales del trabajo, el id del mapa de prescripción
y si la dosis vino de un mapa o fue manual, el track GPS completo, las
líneas guía salvo el ancho y la configuración del implemento. Si un `.jdp`
trae canales de sensores o bloques que no se conocen, se avisa al convertir.
