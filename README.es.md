<div align="center">

<img src="src-tauri/icons/128x128@2x.png" alt="Ícono de BonConverter" width="112" />

<h1>BonConverter</h1>

<p><strong>Abrí los datos que graba tu monitor agrícola y cargá prescripciones en cualquier monitor.</strong></p>

<p>Convierte a shapefile los registros crudos de sembradoras, fertilizadoras y pulverizadoras, y escribe prescripciones de dosis variable en el formato que lee cada monitor. Sin el software de cada marca.</p>

[![Build](https://github.com/marianobonelli/BonConverter/actions/workflows/build.yml/badge.svg)](https://github.com/marianobonelli/BonConverter/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/marianobonelli/BonConverter?display_name=tag)](https://github.com/marianobonelli/BonConverter/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Plataformas](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-555)

[English](README.md) · **Español** · [Português](README.pt.md)

[**Descargar**](https://github.com/marianobonelli/BonConverter/releases/latest) ·
[Registros de trabajo](docs/log-formats.es.md) ·
[Prescripciones](docs/prescriptions.es.md) ·
[Desarrollo](docs/development.es.md)

</div>

![BonConverter convirtiendo registros de Verion](docs/images/work-records.png)

## Características

- **Portable:** un solo ejecutable por sistema operativo. Sin instalación ni
  dependencias.
- **Sin internet:** todo corre en tu computadora; ningún dato sale de ella.
- **Detección automática:** elegís una carpeta (o la arrastrás a la ventana)
  y BonConverter encuentra todos los formatos de monitor que hay adentro,
  recorriendo subcarpetas.
- **Validado antes de convertir:** los archivos sin datos se listan aparte,
  con el motivo y qué hacer.
- **Un shapefile por archivo, o uno fusionado por formato**, opcionalmente en
  `.zip`, listo para QGIS o cualquier GIS.
- **Prescripciones para 30 perfiles de monitor** (beta): la carpeta del
  pendrive, el nombre de archivo, las columnas y la unidad de semilla que
  pide cada uno, con bordes suavizados.
- **Interfaz en español, inglés y portugués.**

## Cómo funciona

```mermaid
flowchart LR
    L1["Registros de trabajo"]:::label ~~~ A["Logs del monitor<br/>Verion · TIM · ControlAgro<br/>Leaf · Microelect · Raven"] --> B(("BonConverter")) --> C["Shapefiles en WGS84<br/>puntos · polígonos · líneas<br/>para QGIS o cualquier GIS"]
    L2["Prescripciones"]:::label ~~~ D["Mapa de prescripción<br/>shapefile · GeoJSON · .zip<br/>o el de otro monitor"] --> E(("BonConverter")) --> F["Pendrive listo para<br/>el monitor elegido<br/>carpeta · columnas"]
    classDef label fill:none,stroke:none,font-weight:bold
```

## Descargar

Bajá la última versión en
[Releases](https://github.com/marianobonelli/BonConverter/releases/latest):

| Sistema | Archivo | Cómo abrirlo |
|---|---|---|
| Windows | `BonConverter_vX.Y.Z.exe` | Ejecutalo. Sin instalador; WebView2 ya viene en Windows 10/11. |
| Linux | `BonConverter_vX.Y.Z.AppImage` | `chmod +x *.AppImage` y ejecutalo. |
| macOS | `BonConverter_vX.Y.Z_macos.zip` | Descomprimilo y abrí `BonConverter.app` con click derecho → Abrir la primera vez (la app no está firmada por Apple). |

## Registros de trabajo

1. Elegí la **carpeta de entrada**: puede tener subcarpetas con archivos de
   uno o varios monitores mezclados.
2. Revisá los **formatos detectados**, con la cantidad de puntos o polígonos
   de cada lote, y mirá cualquiera en el mapa.
3. Elegí la **carpeta de salida** y si querés un shapefile por archivo o uno
   fusionado por formato.
4. Apretá **Convertir**. Si un lote falla, los demás siguen y el reporte dice
   cuál y por qué.

| Monitor | Archivos | Salida |
|---|---|---|
| Verion (Vcom 7.0 / 10.0) | `WorkReg.txt` | Puntos |
| TIM (CS-Oro) | `.gbd` | Puntos |
| ControlAgro (CAS 4500 / 4800 / 5100) | `.CSV` diarios | Puntos |
| Leaf Agrotronics (Map 7 / Orizon) | `.log` | Puntos |
| Microelect (Siembra / Máster) | `Descripcion.txt` + `L0.txt` | Puntos |
| Microelect (ME-950S) | `.kml` | Polígonos |
| Raven (CR7 / CR12) | `.jdp` | Polígonos por producto + líneas de guía |

Columnas, unidades y qué deja afuera cada formato:
**[docs/log-formats.es.md](docs/log-formats.es.md)**.

## Prescripciones (beta)

![La pestaña Prescripciones](docs/images/prescriptions.png)

Cargá un mapa de prescripción (cualquier shapefile o GeoJSON de polígonos,
suelto o en `.zip`, o un archivo hecho para otro monitor), elegí el monitor y
las columnas de dosis, y escribilo en el pendrive. Antes de escribir,
BonConverter muestra las dosis convertidas, los polígonos y el tamaño del
archivo, y avisa si se pasa de los límites del monitor.

**Suavizar bordes y área mínima** convierten los escalones de los píxeles y
las manchas sueltas en zonas limpias, sin huecos ni superposiciones entre
ellas:

| Original | Suavizado | Suavizado + área mínima |
|:---:|:---:|:---:|
| ![Píxeles originales de 10 m](docs/images/rx-original.png) | ![Bordes suavizados](docs/images/rx-smoothed.png) | ![Bordes suavizados con área mínima](docs/images/rx-min-area.png) |

**Monitores:**

- **Shapefile:** John Deere · Trimble (clásico y Precision-IQ) · Precision
  Planting · Stara · Leaf Agrotronics · ControlAgro CAS 5100 · Abelardo Cuffia
  (Agrotax) · Müller Elektronik · ARAG · Raven · Topcon · Plantium · Bosch ·
  Hexagon · Ag Leader · Case IH / New Holland (AFS Pro 1200) · Microelect ·
  cualquier monitor que lea shapefiles.
- **Formatos propios**, escritos sin el software de la marca: Verion Vcom ·
  ControlAgro `.sfv` · Case IH / New Holland `.cn1` · TIM `.srm` · D&E `.pre`
  · ISOBUS (ISOXML `TASKDATA`).

Modelos, carpetas del pendrive, columnas, unidades y límites de cada uno:
**[docs/prescriptions.es.md](docs/prescriptions.es.md)**.

> [!WARNING]
> Todavía no se probaron todos los perfiles en un equipo real. **Revisá
> siempre la prescripción en el monitor antes de trabajar con ella.**

## Contribuir

Son bienvenidos los reportes de errores, monitores y formatos nuevos,
perfiles probados en equipos reales, correcciones y traducciones. Ver
[CONTRIBUTING.md](CONTRIBUTING.md) (en inglés) y [docs/development.es.md](docs/development.es.md).

## Aviso legal

- **Proyecto independiente.** BonConverter no está afiliado a ninguno de los
  fabricantes, marcas o programas mencionados en este repositorio o en la
  app, ni avalado, patrocinado o respaldado por ellos. Todas las marcas y
  nombres de productos pertenecen a sus respectivos dueños y se usan solo
  para identificar los equipos y formatos de archivo con los que
  BonConverter es compatible.
- **Propósito.** El proyecto existe con fines educativos y de
  interoperabilidad: que productores, agrónomos y contratistas puedan abrir
  los datos que graban sus propios equipos y usarlos con los equipos y el
  software que elijan. No incluye ni redistribuye código, bibliotecas,
  firmware ni archivos de ningún fabricante, y no elude ninguna protección
  contra copia, verificación de licencia ni cifrado.
- **Usalo bajo tu propio riesgo.** El software se ofrece "tal cual", sin
  garantía de ningún tipo (ver la [licencia MIT](LICENSE)). Las
  prescripciones manejan máquinas en el campo: revisá cada prescripción en
  el monitor antes de usarla, y revisá los datos convertidos antes de
  confiar en ellos. Los autores no se hacen responsables de ningún daño,
  pérdida o aplicación incorrecta que resulte de su uso.
- **Los términos de tus equipos.** Sos responsable de usar BonConverter de
  acuerdo con los términos de uso de tus propios equipos y software.
- **Titulares de derechos.** Si representás a un fabricante y tenés alguna
  inquietud sobre este proyecto, abrí un issue o contactá al autor, y se va
  a atender.

## Licencia

[MIT](LICENSE) © Mariano Francisco Bonelli. Desarrollado por
[Mariano Bonelli](https://www.linkedin.com/in/mariano-francisco-bonelli/).
