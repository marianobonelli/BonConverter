# Prescriptions (beta)

[← Back to the README](../README.md) · **English** · [Español](prescriptions.es.md) · [Português](prescriptions.pt.md)

How BonConverter turns a prescription map into the files each monitor reads.

- [Input](#input)
- [Edges: smoothing and minimum area](#edges-smoothing-and-minimum-area)
- [Output](#output)
- [Monitors that read shapefiles](#monitors-that-read-shapefiles)
- [Monitors with their own format](#monitors-with-their-own-format)
- [Before using a prescription](#before-using-a-prescription)

![The Prescriptions tab](images/prescriptions.png)

## Input

- **A prescription map:** any polygon shapefile or GeoJSON, loose or in a
  `.zip`, with at least one numeric rate column. Rate columns are recognized
  by their name, or chosen by hand.
- **A prescription made for another monitor**, to move it from one to
  another: ControlAgro `.sfv`, TIM `.srm`, D&E `.pre`, Verion Vcom
  (`productN.map/.dat`), ISOXML (`TASKDATA.XML`, the `TASKDATA` folder or its
  `.zip`) and the Case IH / New Holland `.cn1` card (the folder or any file in
  it). Each product in the file becomes a rate column with its product name
  and unit. Grid formats (Vcom, `.srm`, `.pre`, ISOXML grids) are turned into
  polygons by joining cells with the same rate.

**Coordinates.** If the map is in UTM or in Argentina's Gauss-Krüger zones
(POSGAR 2007/98/94 or Campo Inchauspe) it is converted to WGS84.

**Cut column names.** Shapefiles cut column names to 10 characters, and GDAL
disambiguates repeated ones shifted by one ("Dosis Prescrita 2" becomes
`Dosis Pr_1`): BonConverter rebuilds them in order so one rate isn't
mistaken for another.

## Edges: smoothing and minimum area

Maps made from pixels have stepped edges, and grid prescriptions come back
the same way. **Smooth edges** rounds them, keeping the zones fitted to each
other:

| Original | Smoothed (10 m) | Smoothed (10 m) + minimum area (400 m²) |
|:---:|:---:|:---:|
| ![Original 10 m pixels](images/rx-original.png) | ![Smoothed edges](images/rx-smoothed.png) | ![Smoothed edges with a minimum area](images/rx-min-area.png) |

<sub>Synthetic map of 4 rate zones on 10 m pixels.</sub>

- **Smooth edges** (meters): each border between two zones is smoothed once
  and shared by both, so there are no gaps or overlaps. It goes through the
  middle of the pixel steps, so the smallest possible area changes rate. Try
  3 to 5 times the map's pixel size.
- **Minimum area** (m², up to 1 ha): before smoothing, the patches smaller
  than that (single pixels, specks) are merged into the neighboring zone they
  share the most border with. Specks pin the edges at every corner where three
  or four zones meet; without them, the edges between the large zones come out
  round. 2 to 4 pixels remove the noise; larger values also give up real
  detail. It works even without smoothing.
- **Straight edges** simplifies each border instead of smoothing it.
- **Reduce vertices** keeps only the vertices the curve needs, for monitors
  with a file size limit (simplifying always reduces them).
- **Smooth outline and holes:** the field outline and the holes with no rate
  are left as they are, unless this is on. Where the field touches the
  outline of another one drawn separately, only the stretch of the contact is
  kept.

The map shows the result live, with the original edge dotted on top, and how
much area changes rate.

## Output

- the **folder** the monitor looks for (`Rx`, `AgGPS/Prescriptions`,
  `SendTo2020`, `Datos/Mapas`, ...) and a **file name** that follows its rules
  (8.3 on Agrotax, no dots on Plantium, ...);
- the **columns** it reads (free, fixed by position like Agrotax, or a single
  `DOSISP` with one file per product like Stara);
- the seed **unit** (seeds/ha, thousand/ha, per linear meter or per 10 m,
  using the row spacing) and the rounding it accepts;
- single-part polygons in WGS84.

Before writing, it shows what the result will look like (converted rates with
their area, number of polygons, size) and warns if the monitor's limits are
exceeded. Each profile also has the steps to load the map on the monitor: the
app shows them when you choose it. The requirements of each monitor are
collected in [`src-tauri/src/rx/profiles.rs`](../src-tauri/src/rx/profiles.rs).

## Monitors that read shapefiles

All of them get a WGS84 shapefile (`.shp`, `.shx`, `.dbf` and `.prj`, unless
stated otherwise). "Free columns" means one column per product, `SEMILLA`
(seed) and `FERTI` (`FERTI2`… if there are more), and the column is chosen on
the monitor. Seed is converted to the unit each monitor asks for; converting
to seeds per meter needs the row spacing. Fertilizer and other products are
written as they are (kg/ha, l/ha).

| Monitor | Models | USB folder | Columns | Seed in | Notes |
|---|---|---|---|---|---|
| Generic | Any monitor that reads shapefiles | root | free | the prescription's | Name up to 20 characters, no spaces or accents. |
| John Deere | GreenStar 2 (2600), GreenStar 3 (2630), Gen 4 (4600/4200/4640/4240), G5 | `Rx` | free | the prescription's | Column and unit are chosen when importing. USB drive of 32 GB or less. |
| Trimble classic | EZ-Guide 500, CFX-750/FM-750, FmX/FM-1000 (and TMX-2050/XCN-2050 in classic mode) | `AgGPS/Prescriptions` | free | thousand seeds/ha | 60,000 seeds/ha is written as 60. |
| Trimble Precision-IQ | GFX-350/750/1060/1260, TMX-2050, XCN-750/1050/1060/1260 | `AgData/Prescriptions` | free | thousand seeds/ha | Needs the prescriptions license. |
| Precision Planting | 20\|20 SeedSense Gen 1/2/3 | `SendTo2020` | `DOSISP` (seed) and `AUX3` (another product) | seeds/ha, integers | No `.prj`. Name up to 63 characters. |
| Stara | Topper 4500 / 5500 VT / 6500 | `Datos/Mapas` (`Dados/Mapas` in Portuguese) | a single one, `DOSISP`: one file per product | seeds/m | — |
| Leaf Agrotronics (Crucianelli) | Map 7 VRT / Orizon (2.6.2 or later) | root | free | seeds/m | The name can't have ñ, accents, dots or commas. |
| ControlAgro (SIID) | CAS 5100 / 5100T | root | free | seeds/m | Name up to 8 characters. |
| Abelardo Cuffia (Agrotax) | AG9500 Pro / AG9000 | SD card root | fixed by position: `ferti1`, `ferti2`, `siembra` (unused ones at 0) | seeds per 10 m | `.SHP`, `.SHX`, `.DBF` with an 8.3 name, no `.PRJ`. Up to 50 zones and 64 KB. |
| Abelardo Cuffia (Agrotax) | AGFusion | root | fixed by position: `FertL`, `FertC`, `Semillas` | seeds per 10 m | Same as the AG9500; up to 100 zones and 250 KB. |
| Müller Elektronik | TOUCH800 / TOUCH1200 (ISOBUS-TC) | `SHP` | free | the prescription's | In older versions the folder was `GIS`. |
| Müller Elektronik | BASIC-Terminal / COMFORT / SMART430 / SMART570 (TRACK-Leader) | `ApplicationMaps` | a single one, `DOSISP`: one file per product | the prescription's | — |
| ARAG | Bravo 400S / Delta 80 / Delta70t / Delta80t | `maps` | free | the prescription's | ISOBUS units need the Task Controller license. |
| Raven | Envizio Pro | `ePro/WorkOrders/rxMaps` | free | the prescription's | — |
| Raven | Viper Pro / Viper 4 / 4+ | `RxMaps` | free | the prescription's | Name up to 50 characters. |
| Topcon | X25 / X30 / X35 (Horizon) | `VRC` | free | the prescription's | — |
| Plantium | SBox 7 / SBox 11 | `Prescripciones` | free | seeds/m | The name can't have dots. |
| Bosch | V700 / VA | root | free | seeds/ha | — |
| Hexagon | Ti5 / Ti7 / Ti10 | root | free | the prescription's | Import as "Recommendation map". |
| Ag Leader | Integra / Versa / Compass / InCommand / InSight / Edge | `Rx` | free | the prescription's | — |
| Case IH / New Holland | AFS Pro 1200 / IntelliView 12 | `Shapefile` | free | the prescription's | — |
| Microelect | Siembra ME-324T / Siembra Pro ME-350S | root | free | seeds/m | — |

## Monitors with their own format

Monitors that don't read shapefiles get the prescription in their own format,
written by BonConverter without going through the brand's software. The same
formats can be read, to move a prescription from one monitor to another.

| Monitor | Models | File | Seed in | Notes |
|---|---|---|---|---|
| Verion | Vcom 7.0 / 10.0 | field folder with `product1..4` `.map/.dat/.bmp` | seeds per 10 m | Grid of about 11 × 9 m, like Agromapas 4.0. |
| ControlAgro (SIID) | CAS 4500 (v1.15, EX and older than 1.15) | `.sfv` at the SD card root | seeds/m | Up to 2 seed and 2 fertilizer meters; if it exceeds the size limit, edges are simplified. |
| Case IH / New Holland | AFS Pro 600 / IntelliView III (and Pro 700 / IntelliView IV with firmware older than v32) | `.cn1` folder (Voyager 2 card) | seeds/ha | Up to 499 polygons; holes are joined to the outline with a zero-width bridge. |
| TIM (and Agrometal) | CS-Oro Color GPS / CS-Oro Max / TS-Oro Droid | `.srm` at the card root | seeds per 10 m | Grid of 0.1″ (≈ 3 m); rates are stored in steps. |
| D&E | Terra 5200, Nitro 7200, Aqua 6200 | `.pre` at the Compact Flash root | thousand seeds/ha | Grid as wide as the track width; integer rates. |
| ISOBUS (ISOXML) | AGCO C3000, AFS Pro 700, Kuhn CCI and other ISOBUS terminals | `TASKDATA` folder (or its `.zip`) | seeds/ha | Type 1 or 2 grid, or polygons; version 3 or 4. |

Not supported yet: CAS 4800, John Deere `.fdShape` and Ag Leader `.irx`.

## Before using a prescription

The feature is in beta because not every profile has been tried on a real
unit yet. **Always check a prescription on the monitor before working with
it.** If a profile doesn't work on your unit, please
[open an issue](https://github.com/marianobonelli/BonConverter/issues) saying
which monitor, model and firmware, and what the monitor did with the file.
