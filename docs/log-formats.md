# Work records: formats and output columns

[← Back to the README](../README.md) · **English** · [Español](log-formats.es.md) · [Português](log-formats.pt.md)

What BonConverter reads from each monitor's work records, and what ends up in
the shapefile.

- [General rules](#general-rules)
- [Verion (Vcom 7.0 / 10.0)](#verion-vcom-70--100)
- [TIM (CS-Oro)](#tim-cs-oro)
- [ControlAgro (CAS 4500 / 4800 / 5100)](#controlagro-cas-4500--4800--5100)
- [Leaf Agrotronics (Map 7 / Orizon)](#leaf-agrotronics-map-7--orizon)
- [Microelect fields (Siembra / Máster)](#microelect-fields-siembra--máster)
- [Microelect aerial `.kml` (ME-950S)](#microelect-aerial-kml-me-950s)
- [Raven (CR7 / CR12+)](#raven-cr7--cr12)

## General rules

| Format | Source | Geometry |
|---|---|---|
| Verion (`WorkReg.txt`) | Vcom 7.0/10.0 (the one Agromapas reads) | Points |
| TIM (`.gbd`) | CS-Oro monitors (the one proMAP-Siembra reads) | Points |
| ControlAgro (`LOG.CSV`) | CAS 4500 / 4800 / 5100 (the one MHS reads) | Points |
| Leaf Agrotronics (`.log`) | Map 7 / Orizon (the one LeafView+ reads) | Points |
| Microelect fields (`Descripcion.txt` + `L0.txt`) | Siembra / Máster | Points |
| Microelect aerial `.kml` | ME-950S | Polygons |
| Raven (`.jdp`) | CR7/CR12 consoles (the one uploaded to Slingshot) | Polygons (one layer per product) + guidance lines |

**File names.** Each shapefile is named `<field or file>_<job>_<format>.shp`
(for example `Lote 3_siembra_tim_gbd.shp`). Every shapefile includes
`.shp`/`.shx`/`.dbf`/`.prj` in WGS84.

**Spanish column names.** Column names and the job word (`siembra` =
planting, `labor` = job, `aplicacion` = application) are kept in Spanish, as
the monitors and the tools that read these files expect them.

**Merge by format.** In this mode a `FUENTE` (source) column is added, with the
field each feature came from.

**Dates and time zones.** Dates are written as `dd/mm/yyyy hh:mm:ss`, in local
time, unless stated otherwise. TIM and Raven record date and time in UTC:
BonConverter converts it to the local time of the place where the field is,
based on its coordinates (a field in Córdoba comes out in Argentine time even
if it is converted in another country), with the daylight saving time that
zone had on that date. Time zone boundaries and rules are embedded in the
executable, so no internet is needed. If the file has no valid coordinate, the
computer's time zone is used. The other monitors already record local time
and are exported as is.

**Files that can't be converted.** Every detected file is validated while
searching. Files from a known monitor that have no data (an empty
`WorkReg.txt`, a `.jdp` exported without the job, ...) are listed separately
with the reason and what to do.

## Verion (Vcom 7.0 / 10.0)

- **Reads:** `WorkReg.txt` (text, one per field folder; the `WK` and `SP`
  work rows) and the `machine.cfg` in the same folder.
- **Writes:** points, `<folder>_labor_verion_workreg.shp` ("labor" because
  planters and spreaders use the same format).

| Column | What it is | Unit |
|---|---|---|
| `FECHA_HORA` | Date and time of the point | dd/mm/yyyy hh:mm:ss (24 h) |
| `VELOCIDAD` | Ground speed | km/h |
| `ALTURA` | GPS altitude | m |
| `HDOP` | GPS horizontal precision (lower is better) | — |
| `P1_DT` | Theoretical (target) rate of product 1 | kg/ha |
| `P1_DR` | Actual rate of product 1 | kg/ha |
| `ANCHO` | Application width (`AnchoAplicacion` in `machine.cfg`) | m |

The columns between `FECHA_HORA` and `ANCHO` come from the file header,
without the unit in brackets: if the unit records others (a second product,
`P2-DT[...]`) they show up the same way.

**Not exported:** the `ST` (pass start), `TR` (transit), `AL` (alarms), `AO`
(actuator at limit) and `OP` (operator events) rows, and from the other files
in the folder (`Total.ini`, prescription map, guidance) everything except the
width.

## TIM (CS-Oro)

- **Reads:** `.gbd` (binary, one per field).
- **Writes:** points, `<file>_siembra_tim_gbd.shp`.

| Column | What it is | Unit |
|---|---|---|
| `DENSIDAD` | Seeding density | plants/m |
| `VELOCIDAD` | Ground speed | km/h |
| `FECHA_HORA` | Date and time (recorded in UTC; written in the field's local time) | dd/mm/yyyy hh:mm:ss |

**Not exported:** the record bytes whose meaning is not confirmed (probably
including the target density and status flags) and, in the newer format, the
5 Hz positions.

## ControlAgro (CAS 4500 / 4800 / 5100)

- **Reads:** the CAS daily `.CSV` files (`YYYYMMDD.CSV`, in the folder named
  after the unit's serial number); only the planting reports (`SIE.*`).
- **Writes:** points, `<folder>_siembra_controlagro_csv.shp`, with the same
  columns and names as the "Planting reports" shapefile of MHS. The planting
  columns (from `MS` on) are empty in start and stop reports.

| Column | What it is | Unit |
|---|---|---|
| `#SIID_ID#` | Unique id of the point (as MHS writes it) | — |
| `#DATETIME#` | Date and time in .NET ticks (as MHS writes it) | — |
| `FECHA_HORA` | Date and time of the point | dd/mm/yyyy hh:mm:ss |
| `LAT`, `LONG` | Latitude and longitude | degrees |
| `C_GPS` | GPS heading | degrees |
| `S_GPS` | Satellites | — |
| `A_GPS` | Age of the GPS fix | h:mm:ss |
| `VEL_TRAC` | Tractor speed | km/h |
| `DIST_R_TR` | Distance travelled by the tractor (cumulative) | km |
| `RPM_TRAC` | Engine RPM | rpm |
| `COMB_TRAC` | Fuel consumption | l/100 km |
| `V_BAT` | Battery voltage | V |
| `MARCH_TRAC` | Running time | h:mm:ss |
| `LOT` | Field number in the monitor | — |
| `REPORT` | Report type: `SIE.IS` information, `SIE.IN` start, `SIE.OU` planting stop | — |
| `DESCRIPTI` | `INFO.SIE` in information reports | — |
| `MS` | Planting mode: `SG` coarse seed, `SF` fine seed, `+F` with fertilizer | — |
| `AS` | Planting width | m |
| `SSA` | Active seed rows | — |
| `SFA` | Active fertilizer rows | — |
| `VS` | Planting speed | km/h |
| `VP` | Average planting speed | km/h |
| `HH` | Work capacity | ha/h |
| `DS` | Seeding density | thousand seeds/ha (coarse) or kg/ha (fine) |
| `DI` | Seed distribution (coarse) | seeds/m |
| `SE` | Seed spacing (coarse) | cm |
| `DF` | Fertilizer density | kg/ha |
| `TP` | Partial planting time | h:mm:ss |
| `RS1`–`RS4` | Shaft RPM of each seed meter | rpm |
| `RF1`–`RF4` | Shaft RPM of each fertilizer meter | rpm |
| `RT` | Fan RPM | rpm |

**Not exported:** reports that aren't about planting (per-row alarms `AL.*`
with position and duration, variable-rate map events `GIS.SFV`, the field
summary `LOT.IS` with the configured rate, power on/off) and the
model/firmware/serial on the first line of the file.

## Leaf Agrotronics (Map 7 / Orizon)

- **Reads:** the `.log` files in the field folder (the master `<Field>.log`
  and the `loteNNN_NNNN.log` sessions), joined and sorted by time.
- **Writes:** points, `<folder>_siembra_leaf_agrotronics_log.shp`.

| Column | What it is | Unit |
|---|---|---|
| `X`, `Y` | Longitude and latitude | degrees |
| `VELOCIDAD` | Ground speed | km/h |
| `DENSIDAD` | Seeding density | seeds/m |
| `ALTITUD` | Altitude | m |
| `ANCHO` | Working width (computed: ha/h × 10 ÷ km/h of the block) | m |
| `FECHA_HORA` | Date and time (each point 3 s after the previous one in the block) | dd/mm/yyyy hh:mm:ss |

**Not exported:** per-sensor alarm events (their types are not confirmed), the
aggregates of each block (ha/h, ha) and the field name and number in the
header.

## Microelect fields (Siembra / Máster)

- **Reads:** the field folder, with `Descripcion.txt` (header), `L0.txt`
  (data) and `Info.txt` (date and what each output dispenses).
- **Writes:** points, `<folder>_siembra_microelect_lotes.shp`. Columns come
  from `Descripcion.txt` (cut to 10 characters); these are the ones of the
  units seen so far. The manufacturer doesn't document the rate units: they
  depend on how the unit is configured.

| Column | What it is | Unit |
|---|---|---|
| `Latitud`, `Longitud` | Position | degrees |
| `Ancho Izq`, `Ancho Der` | Working width on each side | m (probably) |
| `CABECERA` | 1 = headland or end of pass, 0 = normal pass | — |
| `Velocidad` | Ground speed | km/h |
| `Dosis S1`–`Dosis S4` | Actual rate of each output | the unit's |
| `SAL_S1`–`SAL_S4` | What each output dispenses according to `Info.txt`: `SIEMBRA` (seed), `FERT1`, `FERT2` (empty if unused) | — |
| `Dosis S1 T`–`Dosis S4 T` | Target rate of each output | the unit's |
| `FECHA_HORA` | Date (from `Info.txt`) and time of the point; only the time if the unit didn't record the date | dd/mm/yyyy hh:mm:ss |
| `CORR_ANT_X/Y/V/H` | Antenna offset (configuration) | — |
| `REND_INST`, `REND_ACUM` | Instantaneous and cumulative forage yield (empty when planting) | — |
| `SIEMBRA_1`–`SIEMBRA_15` | Counter of each row unit ("Semilla Metros/Parcela") | seeds/m (per the header) |
| `PROM_SIEMB` | Average of the row units that had data | the counters' |
| `Target Sie` | Planting target | the unit's |
| `Promedio S` | Planting average computed by the unit | the unit's |
| `Apertura S` | Forage sensor opening (−1 = no data) | pulses |
| `Factor Cal`, `Offset`, `IndiceOffs` | Calibration | — |
| `PULV_REAL`, `PULV_OBJ` | Actual and target spraying | the unit's |

**Not exported:** from `Info.txt`, the hectares, the % saved, the comments and
the tonnes; the AB lines of `PtoAB.txt`.

## Microelect aerial `.kml` (ME-950S)

- **Reads:** the `.kml` the unit records (one cell per element).
- **Writes:** polygons, `<file>_aplicacion_microelect_kml_aereo.shp`.

| Column | What it is | Unit |
|---|---|---|
| `DOSIS_S1`–`DOSIS_S4` | Rate of each output (the file doesn't say the unit) | the unit's |
| `REND_INST` | Instantaneous forage yield (−1 = no data) | kg/ha |
| `ACUM_FJE` | Cumulative forage (−1 = no data) | kg |
| `VELOCIDAD` | Ground speed | km/h |
| `HORA` | Time of the cell (the file has no date) | hh:mm |
| `COLOR` | Style of the cell in the KML | — |

**Not exported:** the altitude (always 10), the start and end time with
seconds, the model/firmware and the style colors.

## Raven (CR7 / CR12+)

- **Reads:** the `.jdp` in the console's `jobs` folder (a zip with
  `job.json`, the job's binary `.jdf` and `field.json`).
- **Writes:** one polygon shapefile per product,
  `<job> - <product> (<unit>)_siembra_raven_jdp.shp` (one polygon per section
  that was on in each record), and another with guidance lines.

A `.jdp` yields several layers, like the Slingshot export: one polygon layer
per product of the job (for example seed and fertilizer) and another with the
guidance lines. Each one is listed separately among the detected formats, and
in "Merge by format" mode each layer goes to its own shapefile (for example,
the planter of every job in one and the spreader in another). If a `.jdp`
can't be converted (for example, the console exported it without the job
data), it is still listed and converting it explains why and what to do.

| Column | What it is | Unit |
|---|---|---|
| `SECCION` | Section number (row or boom section) | — |
| `DOSIS_REAL` | Rate applied in that section | `UNIDAD`'s |
| `DOSIS_OBJ` | Target rate (from the prescription or manual) | `UNIDAD`'s |
| `VELOCIDAD` | Ground speed | km/h |
| `ELEVACION` | GPS elevation | m |
| `RUMBO` | Heading (0 = north, clockwise) | degrees |
| `FECHA_HORA` | Date and time (recorded in UTC; written in the field's local time) | dd/mm/yyyy hh:mm:ss |
| `PRODUCTO` | Product name in the console | — |
| `UNIDAD` | Rate unit: `kg/ha`, `miles sem/ha` (thousand seeds/ha)… | — |
| `LOTE` | Field name in the console | — |

Guidance lines have a single column, `ANCHO` (pass width, m).

**Not exported:** the job totals, the prescription map id and whether the rate
came from a map or was manual, the full GPS track, the guidance lines except
the width, and the implement setup. If a `.jdp` has unknown sensor channels or
blocks, the conversion warns about it.
