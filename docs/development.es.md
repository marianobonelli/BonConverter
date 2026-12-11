# Desarrollo

[← Volver al README](../README.es.md) · [English](development.md) · **Español** · [Português](development.pt.md)

- [Preparación](#preparación)
- [Tests](#tests)
- [Estructura del código](#estructura-del-código)
- [Sumar un formato de registro](#sumar-un-formato-de-registro)
- [Empaquetado portable](#empaquetado-portable)
- [Builds y releases por CI](#builds-y-releases-por-ci)
- [Diseño](#diseño)

## Preparación

Requiere Rust (`rustup`) y, en Windows, las Visual Studio Build Tools con el
workload "Desktop development with C++". El frontend es HTML/CSS/JS plano
en `ui/` sin build step: no hace falta Node ni npm.

```sh
cargo install tauri-cli --version "^2.0.0" --locked   # una sola vez
cd src-tauri
cargo tauri dev     # ventana de desarrollo, recarga el Rust al recompilar
```

## Tests

```sh
cd src-tauri
cargo test          # engine.rs, formats/, shapefile.rs, rx/
cargo clippy
```

Las pruebas contra datos reales no corren por defecto; los archivos no son
parte del repo:

```sh
# Busca y valida todo lo que haya en una carpeta; con BONCONVERTER_OUT_DIR además convierte.
BONCONVERTER_SAMPLES=<carpeta> cargo test --release scan_real_folder -- --ignored --nocapture
# Lee una prescripción y la exporta para todos los monitores.
BONCONVERTER_RX=<archivo-o-carpeta> BONCONVERTER_RX_OUT=<carpeta> cargo test rx_real_file -- --ignored --nocapture
# Lee (y vuelve a escribir) todos los archivos de prescripción nativos (.sfv, .srm, .pre, Vcom, ISOXML, .cn1) que haya en una carpeta.
BONCONVERTER_SAMPLES=<carpeta> cargo test -- --ignored --nocapture rx::import rx::native
```

## Estructura del código

| Ruta | Qué contiene |
|---|---|
| `src-tauri/src/formats/` | Un módulo por formato de registro (`detect()`, `check()`, `parse()`), registrado en `formats::registry()`. |
| `src-tauri/src/engine.rs`, `shapefile.rs` | La conversión genérica y el escritor de SHP/SHX/DBF/PRJ. |
| `src-tauri/src/rx/` | Prescripciones: lectura (`read.rs`, `import/`), perfiles de monitor (`profiles.rs`), escritores nativos (`native/`) y exportación (`mod.rs`). |
| `src-tauri/src/commands.rs` | Los comandos de Tauri que llama la interfaz. |
| `ui/` | La interfaz (`app.js`, `rx.js`, traducciones en `i18n.js`). |

El suavizado de bordes viene de una crate externa fijada por tag de git en
`src-tauri/Cargo.toml`; los arreglos al motor de suavizado van a ese
repositorio.

## Sumar un formato de registro

1. Crear `src-tauri/src/formats/<marca>_<formato>.rs` con:
   - `detect()`: encuentra los candidatos (un archivo o una carpeta de lote,
     según el formato) filtrando el índice de archivos que se arma una sola
     vez por búsqueda. Tiene que ser barato y descartar en silencio lo que
     solo comparte la extensión (un `.csv` cualquiera).
   - `parse()`: decodifica cada unidad a `Feature`s genéricas.
   - `check()`, si hace falta: lo que sí es del monitor pero está vacío o
     dañado se rechaza acá y se lista como no convertible. Por defecto
     parsea entero; `empty_reason()` da el motivo.
2. Registrarlo en `formats::registry()`.
3. Si un mismo archivo da varias salidas (como Raven: una capa por
   producto), `detect()` devuelve un grupo por salida, distinguidos por
   `sub_unit`.
4. Si las columnas de dosis no se llaman como tales (ControlAgro usa `DS`,
   `DF`), declararlas en `dose_fields()` para que la vista previa colore el
   mapa por ellas.
5. Documentar las columnas de salida en [log-formats.es.md](log-formats.es.md).

No hace falta tocar `shapefile.rs` (el escritor es genérico, para puntos,
polígonos y líneas) ni la UI.

## Empaquetado portable

```sh
cargo tauri build
```

- **Windows**: el `.exe` suelto que queda en `src-tauri/target/release/bonconverter.exe`
  (corre sin instalar; WebView2 ya viene en Windows 10/11), renombrado a
  `BonConverter_vX.Y.Z.exe` (el CI lo hace solo). El instalador NSIS/MSI que
  también genera `cargo tauri build` no hace falta.
- **Linux**: el `.AppImage` de `src-tauri/target/release/bundle/appimage/`, un
  solo archivo ejecutable.
- **macOS**: comprimir en `.zip` el `.app` de `src-tauri/target/release/bundle/macos/`.
  Sin certificado de Apple Developer no se puede firmar ni notarizar, así que
  Gatekeeper avisa la primera vez que se abre (click derecho → Abrir).

Cada SO solo puede compilar su propio paquete (Tauri compila nativo): los
builds de Linux y macOS hay que generarlos en ese SO, o en CI.

## Builds y releases por CI

`.github/workflows/build.yml` compila Windows/Linux/macOS en paralelo en
runners de GitHub.

- **Manual, sin crear release**: pestaña *Actions* → "Build" → *Run workflow*.
  Los tres builds quedan como artefactos descargables de esa corrida (se
  borran a los 90 días).
- **Taguear una versión** compila los tres y crea un GitHub Release con los
  archivos adjuntos:
  ```sh
  git tag vX.Y.Z
  git push origin vX.Y.Z
  ```
  Antes, subí la versión en `src-tauri/Cargo.toml` y en `src-tauri/tauri.conf.json`
  (y `APP_RELEASE_DATE` en `commands.rs`): el build falla si esas dos
  versiones no coinciden entre sí o con el tag.

## Diseño

Tema inspirado en VS Code "Dark Modern": fondo `#1f1f1f`/`#181818`,
tipografía Segoe UI / Consolas (ver `ui/styles.css`), con el verde/turquesa
del ícono como acento. Es un tema oscuro único, sin modo claro.

El ícono (`src-tauri/icons/source-icon-1024.png`) es un tile navy con el
glyph turquesa "sync_alt" de Material Icons (Apache-2.0), sin ningún logo de
Google ni de terceros. Para regenerarlo después de tocar la fuente:

```sh
cargo tauri icon src-tauri/icons/source-icon-1024.png
```

Las capturas de `docs/images/` están sacadas de la app con datos sintéticos
(lotes y dosis inventados), no de campos reales.
