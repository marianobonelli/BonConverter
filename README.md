<div align="center">

<img src="src-tauri/icons/128x128@2x.png" alt="BonConverter icon" width="112" />

<h1>BonConverter</h1>

<p><strong>Open the data your agricultural monitor records, and load prescriptions on any monitor.</strong></p>

<p>Converts the raw logs of planters, spreaders and sprayers to shapefiles, and writes variable-rate prescriptions in the format each monitor reads. No brand software needed.</p>

[![Build](https://github.com/marianobonelli/BonConverter/actions/workflows/build.yml/badge.svg)](https://github.com/marianobonelli/BonConverter/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/marianobonelli/BonConverter?display_name=tag)](https://github.com/marianobonelli/BonConverter/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-555)

**English** · [Español](README.es.md) · [Português](README.pt.md)

[**Download**](https://github.com/marianobonelli/BonConverter/releases/latest) ·
[Work records](docs/log-formats.md) ·
[Prescriptions](docs/prescriptions.md) ·
[Development](docs/development.md)

</div>

![BonConverter converting Verion work records](docs/images/work-records.png)

## Features

- **Portable:** a single executable per OS. No installation, no dependencies.
- **Offline:** everything runs on your computer; no data leaves it.
- **Automatic detection:** pick a folder (or drop it on the window) and
  BonConverter finds every monitor format inside, walking subfolders.
- **Validated before converting:** files with no data are listed apart, with
  the reason and what to do.
- **One shapefile per file, or merged per format**, optionally zipped, ready
  for QGIS or any GIS.
- **Prescriptions for 30 monitor profiles** (beta): the right USB folder, file name,
  columns and seed unit for each one, with smoothed edges.
- **Interface in English, Spanish and Portuguese.**

## How it works

```mermaid
flowchart LR
    L1["Work records"]:::label ~~~ A["Monitor logs<br/>Verion · TIM · ControlAgro<br/>Leaf · Microelect · Raven"] --> B(("BonConverter")) --> C["Shapefiles in WGS84<br/>points · polygons · lines<br/>for QGIS or any GIS"]
    L2["Prescriptions"]:::label ~~~ D["Prescription map<br/>shapefile · GeoJSON · .zip<br/>or another monitor's file"] --> E(("BonConverter")) --> F["USB drive ready for<br/>the chosen monitor<br/>folder · name · columns"]
    classDef label fill:none,stroke:none,font-weight:bold
```

## Download

Get the latest version in
[Releases](https://github.com/marianobonelli/BonConverter/releases/latest):

| OS | File | How to run it |
|---|---|---|
| Windows | `BonConverter_vX.Y.Z.exe` | Run it. No installer; WebView2 already ships with Windows 10/11. |
| Linux | `BonConverter_vX.Y.Z.AppImage` | `chmod +x *.AppImage` and run it. |
| macOS | `BonConverter_vX.Y.Z_macos.zip` | Unzip it and open `BonConverter.app` with right click → Open the first time (the app is not signed by Apple). |

## Work records

1. Choose the **input folder**: it can have subfolders with files from one or
   several monitors mixed together.
2. Check the **detected formats**, with the number of points or polygons of
   each field, and preview any of them on the map.
3. Choose the **output folder** and whether you want one shapefile per file or
   one merged per format.
4. Press **Convert**. If one field fails, the others go on and the report says
   which one and why.

| Monitor | Files | Output |
|---|---|---|
| Verion (Vcom 7.0 / 10.0) | `WorkReg.txt` | Points |
| TIM (CS-Oro) | `.gbd` | Points |
| ControlAgro (CAS 4500 / 4800 / 5100) | daily `.CSV` | Points |
| Leaf Agrotronics (Map 7 / Orizon) | `.log` | Points |
| Microelect (Siembra / Máster) | `Descripcion.txt` + `L0.txt` | Points |
| Microelect (ME-950S) | `.kml` | Polygons |
| Raven (CR7 / CR12) | `.jdp` | Polygons per product + guidance lines |

Columns, units and what each format leaves out:
**[docs/log-formats.md](docs/log-formats.md)**.

## Prescriptions (beta)

![The Prescriptions tab](docs/images/prescriptions.png)

Load a prescription map (any polygon shapefile or GeoJSON, loose or in a `.zip`,
or a file made for another monitor), choose the monitor and the
rate columns, and write it to the USB drive. Before writing, BonConverter
shows the converted rates, the polygons and the file size, and warns if the
monitor's limits are exceeded.

**Smooth edges and minimum area** turn pixel steps and specks into clean
zones, with no gaps or overlaps between them:

| Original | Smoothed | Smoothed + minimum area |
|:---:|:---:|:---:|
| ![Original 10 m pixels](docs/images/rx-original.png) | ![Smoothed edges](docs/images/rx-smoothed.png) | ![Smoothed edges with a minimum area](docs/images/rx-min-area.png) |

**Monitors:**

- **Shapefile:** John Deere · Trimble (classic and Precision-IQ) · Precision
  Planting · Stara · Leaf Agrotronics · ControlAgro CAS 5100 · Abelardo Cuffia
  (Agrotax) · Müller Elektronik · ARAG · Raven · Topcon · Plantium · Bosch ·
  Hexagon · Ag Leader · Case IH / New Holland (AFS Pro 1200) · Microelect ·
  any generic shapefile monitor.
- **Native formats**, written without the brand's software: Verion Vcom ·
  ControlAgro `.sfv` · Case IH / New Holland `.cn1` · TIM `.srm` · D&E `.pre`
  · ISOBUS (ISOXML `TASKDATA`).

Models, USB folders, columns, units and limits of each one:
**[docs/prescriptions.md](docs/prescriptions.md)**.

> [!WARNING]
> Not every profile has been tried on a real unit yet. **Always check a
> prescription on the monitor before working with it.**

## Contributing

Bug reports, new monitors and formats, profiles tried on real units, fixes
and translations are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) and
[docs/development.md](docs/development.md).

## Legal notice

- **Independent project.** BonConverter is not affiliated with, endorsed,
  sponsored or supported by any of the manufacturers, brands or software
  mentioned in this repository or in the app. All trademarks and product
  names belong to their respective owners and are used only to identify the
  equipment and file formats BonConverter is compatible with.
- **Purpose.** The project exists for educational and interoperability
  purposes: to let farmers, agronomists and service providers open the data
  their own equipment records, and use it with the equipment and software of
  their choice. It doesn't include or redistribute code, libraries, firmware
  or files from any manufacturer, and it doesn't bypass any copy protection,
  license check or encryption.
- **Use it at your own risk.** The software is provided "as is", without
  warranty of any kind (see the [MIT license](LICENSE)). Prescriptions drive
  machines in the field: check every prescription on the monitor before
  using it, and check converted data before relying on it. The authors are
  not liable for any damage, loss or wrong application resulting from its
  use.
- **Your equipment's terms.** You are responsible for using BonConverter
  according to the terms of use of your own equipment and software.
- **Rights holders.** If you represent a manufacturer and have a concern about
  this project, please open an issue or contact the author, and it will be
  addressed.

## License

[MIT](LICENSE) © Mariano Francisco Bonelli. Developed by
[Mariano Bonelli](https://www.linkedin.com/in/mariano-francisco-bonelli/).
