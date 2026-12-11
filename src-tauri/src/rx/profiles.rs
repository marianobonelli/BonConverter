//! How each monitor wants the prescription: folder on the USB drive, file
//! name rules, columns, units and limits, as documented for loading a
//! prescription on each model. Nothing here is guessed: a monitor whose
//! requirements are not clearly documented (the CAS 4800 units, for
//! example) has no profile yet.

/// Unit in which the monitor expects the seed rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeedUnit {
    /// Whatever the prescription has (the monitor asks for the unit on
    /// import).
    AsIs,
    PerHa,
    ThousandPerHa,
    PerMeter,
    Per10m,
}

impl SeedUnit {
    pub fn id(self) -> &'static str {
        match self {
            SeedUnit::AsIs => "as_is",
            SeedUnit::PerHa => "per_ha",
            SeedUnit::ThousandPerHa => "thousand_per_ha",
            SeedUnit::PerMeter => "per_meter",
            SeedUnit::Per10m => "per_10m",
        }
    }

    pub fn from_id(id: &str) -> Option<SeedUnit> {
        Some(match id {
            "as_is" => SeedUnit::AsIs,
            "per_ha" => SeedUnit::PerHa,
            "thousand_per_ha" => SeedUnit::ThousandPerHa,
            "per_meter" => SeedUnit::PerMeter,
            "per_10m" => SeedUnit::Per10m,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            SeedUnit::AsIs => "as in the prescription",
            SeedUnit::PerHa => "seeds/ha",
            SeedUnit::ThousandPerHa => "thousand seeds/ha",
            SeedUnit::PerMeter => "seeds per linear metre",
            SeedUnit::Per10m => "seeds per 10 m",
        }
    }

    /// Needs the row spacing to convert from area to linear metre (or the
    /// other way round).
    pub fn is_linear(self) -> bool {
        matches!(self, SeedUnit::PerMeter | SeedUnit::Per10m)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductKind {
    Seed,
    /// Fertilizer or another per-area input (kg/ha, l/ha): passed through as is.
    Other,
}

#[derive(Clone, Copy, Debug)]
pub struct Slot {
    /// Column name in the DBF.
    pub name: &'static str,
    pub kind: ProductKind,
    /// For display.
    pub label: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub enum Columns {
    /// One column per chosen product (SEMILLA, FERTI, FERTI2, ...): the
    /// monitor lets you choose which one to use on import.
    Free,
    /// Exactly these columns, in this order; unused ones are filled with
    /// zeros (the monitor reads them by position).
    Fixed(&'static [Slot]),
    /// Like `Fixed`, but unused columns are not written.
    Named(&'static [Slot]),
    /// The monitor reads a single column with this name: one file per
    /// product.
    OnePerFile(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameStyle {
    /// Letters, digits, `_` and `-` (no spaces, accents, ñ, periods or commas).
    Safe,
    /// MS-DOS 8.3: up to 8 letters/digits, upper case.
    Dos83,
}

#[derive(Clone, Copy, Debug)]
pub struct Profile {
    pub id: &'static str,
    pub brand: &'static str,
    pub models: &'static str,
    /// Folder inside the USB drive ("" = root), with `/` as separator.
    pub folder: &'static str,
    pub name_style: NameStyle,
    pub name_max: usize,
    pub write_shx: bool,
    pub write_prj: bool,
    /// Upper-case extensions (.SHP/.DBF), as the monitor documentation shows them.
    pub upper_ext: bool,
    pub columns: Columns,
    pub seed_unit: SeedUnit,
    pub seed_decimals: u8,
    pub other_decimals: u8,
    pub max_zones: Option<usize>,
    pub max_kb: Option<usize>,
    pub max_rates: Option<usize>,
    /// Steps and caveats on the monitor.
    pub notes: &'static [&'static str],
    /// Proprietary format (not a shapefile): who writes it and what extra data it needs.
    pub native: Option<super::native::Native>,
    /// Default unit for non-seed inputs, for the formats that store it
    /// ("kg/ha" or "l/ha").
    pub other_unit: &'static str,
}

const BASE: Profile = Profile {
    id: "",
    brand: "",
    models: "",
    folder: "",
    name_style: NameStyle::Safe,
    name_max: 20,
    write_shx: true,
    write_prj: true,
    upper_ext: false,
    columns: Columns::Free,
    seed_unit: SeedUnit::AsIs,
    seed_decimals: 2,
    other_decimals: 2,
    max_zones: None,
    max_kb: None,
    max_rates: None,
    notes: &[],
    native: None,
    other_unit: "kg/ha",
};

pub const PROFILES: &[Profile] = &[
    Profile {
        id: "generic",
        brand: "Generic",
        models: "WGS84 shapefile for any monitor that reads shapefiles",
        notes: &[
            "Polygon shapefile in WGS84 (EPSG:4326), one column per product, units as they come in the prescription.",
            "If your monitor is not listed, check its manual for the folder, unit and column name it expects.",
        ],
        ..BASE
    },
    Profile {
        id: "john_deere",
        brand: "John Deere",
        models: "GreenStar 2 (2600), GreenStar 3 (2630), Gen 4 (4600/4200/4640/4240), G5",
        folder: "Rx",
        max_rates: Some(254),
        notes: &[
            "A single Rx folder at the root of the USB drive (or of the CF card on the GS2), uncompressed, with the shapefiles of all fields.",
            "You choose the rate column and the unit on the display when importing.",
            "Use a USB drive of 32 GB or less.",
            "Gen 4: a rate of 0 shows in black and turns sections off if section control is on.",
            "Gen 4: requires the CommandCenter Premium activation and an implement with a task controller connected.",
        ],
        ..BASE
    },
    Profile {
        id: "trimble_classic",
        brand: "Trimble",
        models: "EZ-Guide 500, CFX-750 / FM-750, FmX / FM-1000 (and TMX-2050 or XCN-2050 in classic mode)",
        folder: "AgGPS/Prescriptions",
        seed_unit: SeedUnit::ThousandPerHa,
        seed_decimals: 3,
        notes: &[
            "Seed in thousand seeds/ha: 60,000 seeds/ha is written as 60; 57,600 as 57.6.",
            "You choose the rate column when selecting the prescription, and it is usually not the default one. Scale factor: 1.",
            "Keep the capitalization: AgGPS. Variable rate must be unlocked.",
            "The FmX only shows the map when the machine is near the field.",
        ],
        ..BASE
    },
    Profile {
        id: "trimble_piq",
        brand: "Trimble",
        models: "Precision-IQ: GFX-350/750/1060/1260, TMX-2050, Case IH/New Holland XCN-750/1050/1060/1260",
        folder: "AgData/Prescriptions",
        seed_unit: SeedUnit::ThousandPerHa,
        seed_decimals: 3,
        notes: &[
            "When choosing the seed column, the unit is Ks/Ha (thousand seeds/ha).",
            "A single AgData folder and a single Prescriptions folder. Requires the prescriptions license.",
            "If it doesn't show up, the display may be in classic mode: try AgGPS/Prescriptions.",
        ],
        ..BASE
    },
    Profile {
        id: "precision_planting",
        brand: "Precision Planting",
        models: "20|20 SeedSense Gen 1 / Gen 2 / Gen 3",
        folder: "SendTo2020",
        name_max: 63,
        write_prj: false,
        columns: Columns::Named(&[
            Slot { name: "DOSISP", kind: ProductKind::Seed, label: "Seed" },
            Slot { name: "AUX3", kind: ProductKind::Other, label: "Fertilizer" },
        ]),
        seed_unit: SeedUnit::PerHa,
        seed_decimals: 0,
        other_decimals: 1,
        notes: &[
            "Only .shp, .shx and .dbf in the SendTo2020 folder (no .prj or other files).",
            "Population in seeds/ha, as a whole number.",
            "You choose the column on the monitor; with more than one drive, repeat the assignment for each one.",
            "On older monitors the seed column must be named Prop_meta.",
            "If the prescription doesn't cover the whole field, export the boundary too.",
        ],
        ..BASE
    },
    Profile {
        id: "stara",
        brand: "Stara",
        models: "Topper 4500 / 5500 VT / 6500",
        folder: "Datos/Mapas",
        columns: Columns::OnePerFile("DOSISP"),
        seed_unit: SeedUnit::PerMeter,
        seed_decimals: 2,
        notes: &[
            "With the monitor in Portuguese the folder is Dados/Mapas.",
            "It only reads the DOSISP column: one file per product.",
            "Seed in seeds per metre (in steps of 0.01); fertilizer in kg/ha.",
            "After importing: Menú › Implemento › Taxa de aplicação › Modo de aplicação › Mapa VRT. The «taxa padrão» is the rate outside the map.",
            "Format and empty the USB drive before copying the folder.",
        ],
        ..BASE
    },
    Profile {
        id: "leaf",
        brand: "Leaf Agrotronics (Crucianelli)",
        models: "Map 7 VRT / Orizon (version 2.6.2 or later)",
        seed_unit: SeedUnit::PerMeter,
        notes: &[
            "Loose files at the root of the USB drive, no folder. The name can't have ñ, accents, periods or commas.",
            "Menú › Informes › 2.ª pantalla › Agregar lote › Agregar prescripciones: choose the column, the unit (kg/ha or seeds/metre), the default rate and the edge mode (MAYOR / PROMEDIO / MENOR).",
            "Save and activate the field, and switch the rate from Manual to Automática.",
        ],
        ..BASE
    },
    Profile {
        id: "controlagro_5100",
        brand: "ControlAgro (SIID)",
        models: "CAS 5100 / 5100T",
        name_max: 8,
        seed_unit: SeedUnit::PerMeter,
        notes: &[
            "The four shapefile parts loose at the root of the USB drive.",
            "The monitor takes the number as is, without a unit: seed in seeds per linear metre, fertilizer in kg/ha.",
            "Attributes are assigned on the monitor.",
        ],
        ..BASE
    },
    Profile {
        id: "cuffia_ag9500",
        brand: "Abelardo Cuffia (Agrotax)",
        models: "AG9500 Pro / AG9000",
        name_style: NameStyle::Dos83,
        name_max: 8,
        write_prj: false,
        upper_ext: true,
        columns: Columns::Fixed(&[
            Slot { name: "ferti1", kind: ProductKind::Other, label: "Ferti 1 (kg/ha)" },
            Slot { name: "ferti2", kind: ProductKind::Other, label: "Ferti 2 (kg/ha)" },
            Slot { name: "siembra", kind: ProductKind::Seed, label: "Seeds (per 10 m)" },
        ]),
        seed_unit: SeedUnit::Per10m,
        seed_decimals: 1,
        other_decimals: 1,
        max_zones: Some(50),
        max_kb: Some(64),
        notes: &[
            ".SHP, .SHX and .DBF with an 8.3 name, at the root of the SD card. From a USB drive: Dosificación variable › Copiar presc. en memoria SD.",
            "The monitor doesn't need the .SHX, but without it the map can't be opened in QGIS to check it.",
            "Three numeric fields in order: Ferti 1, Ferti 2, Seeds (per 10 m). The unused one is filled with zeros.",
            "Enable it in Dosificación variable › Dosificación automática.",
            "Up to 50 zones and 64 KB; with updated software, 100 polygons and less than 100 KB.",
        ],
        ..BASE
    },
    Profile {
        id: "cuffia_agfusion",
        brand: "Abelardo Cuffia (Agrotax)",
        models: "AGFusion",
        name_style: NameStyle::Dos83,
        name_max: 8,
        write_prj: false,
        upper_ext: true,
        columns: Columns::Fixed(&[
            Slot { name: "FertL", kind: ProductKind::Other, label: "Fert L, in-row (kg/ha)" },
            Slot { name: "FertC", kind: ProductKind::Other, label: "Fert C, side-band (kg/ha)" },
            Slot { name: "Semillas", kind: ProductKind::Seed, label: "Seeds (per 10 m)" },
        ]),
        seed_unit: SeedUnit::Per10m,
        seed_decimals: 1,
        other_decimals: 1,
        max_zones: Some(100),
        max_kb: Some(250),
        notes: &[
            "Loose files at the root: the console doesn't see them inside a folder.",
            "The SD card and the USB drive must be formatted FAT, not FAT32.",
            "Copy it from the USB drive to the SD card from the metering menu (Copiar prescripciones en SD) and enable it in Dosificación automática.",
        ],
        ..BASE
    },
    Profile {
        id: "muller_touch",
        brand: "Müller Elektronik",
        models: "TOUCH800 / TOUCH1200 (ISOBUS-TC)",
        folder: "SHP",
        notes: &[
            "In older versions the folder was called GIS.",
            "Open it with the ISOBUS-TC app (active license): Fields › choose the field › load the map.",
            "You can import several maps but only one is used at a time; one map per metering unit requires the MULTI-Control license.",
        ],
        ..BASE
    },
    Profile {
        id: "muller_basic",
        brand: "Müller Elektronik",
        models: "BASIC-Terminal / COMFORT / SMART430 / SMART570 (TRACK-Leader)",
        folder: "ApplicationMaps",
        columns: Columns::OnePerFile("DOSISP"),
        notes: &["In TRACK-Leader, define a «map format» that links the DOSISP column to the rate."],
        ..BASE
    },
    Profile {
        id: "arag",
        brand: "ARAG",
        models: "Bravo 400S / Delta 80 / Delta70t / Delta80t",
        folder: "maps",
        notes: &[
            "Bravo 400S / Delta 80: Home › F4 Gestión de memorias › Pendrive › mapas › Copiar a memoria interna; then F3 Nuevo trabajo and choose the map.",
            "Delta70t/80t (ISOBUS): Aplicaciones › Datos › Importar shapefile; requires the Task Controller license.",
        ],
        ..BASE
    },
    Profile {
        id: "raven_envizio",
        brand: "Raven",
        models: "Envizio Pro",
        folder: "ePro/WorkOrders/rxMaps",
        ..BASE
    },
    Profile {
        id: "raven_viper",
        brand: "Raven",
        models: "Viper Pro / Viper 4 / 4+",
        folder: "RxMaps",
        name_max: 50,
        notes: &[
            "Viper Pro: depending on the version, the RxMaps folder goes inside Viper/Misc. It controls up to five products, one column per product.",
            "Viper 4: the USB import manager finds the shapefiles; limit of about one million vertices.",
        ],
        ..BASE
    },
    Profile {
        id: "topcon",
        brand: "Topcon",
        models: "X25 / X30 / X35 (Horizon)",
        folder: "VRC",
        notes: &["Application unit: kg/ha. It also accepts ISOXML tasks."],
        ..BASE
    },
    Profile {
        id: "plantium",
        brand: "Plantium",
        models: "SBox 7 / SBox 11",
        folder: "Prescripciones",
        seed_unit: SeedUnit::PerMeter,
        notes: &[
            "Any folder name works; the files go inside it, uncompressed. The name can't contain periods.",
            "Import from the Administrador de archivos (file manager), filtering by Prescripciones. You choose each product's column on the monitor.",
            "On-screen units: s/m or kg/ha for planting; l/ha for spraying. FAT32 USB drive and version 1.8 or later.",
        ],
        ..BASE
    },
    Profile {
        id: "bosch",
        brand: "Bosch",
        models: "V700 / VA",
        seed_unit: SeedUnit::PerHa,
        seed_decimals: 0,
        notes: &["Loose shapefile at the root of the USB drive, not inside folders. Unit to select on the monitor: seeds/ha."],
        ..BASE
    },
    Profile {
        id: "hexagon",
        brand: "Hexagon",
        models: "Ti5 / Ti7 / Ti10",
        notes: &[
            "Loose shapefile at the root of the USB drive.",
            "Menú Configuración › Archivos › Importar del USB › Mapa de recomendación («Mapa de aplicación» is for an as-applied coverage).",
        ],
        ..BASE
    },
    Profile {
        id: "ag_leader",
        brand: "Ag Leader",
        models: "Integra / Versa / Compass / InCommand / InSight / Edge",
        folder: "Rx",
        notes: &["When importing, choose the column and check in the preview that the values are real rates before accepting."],
        ..BASE
    },
    Profile {
        id: "cnh_afs",
        brand: "Case IH / New Holland",
        models: "AFS Pro 1200 / IntelliView 12",
        folder: "Shapefile",
        notes: &["Case Pro 700: after importing, power off and let the display shut down by itself; if the map only shows an outline, change the style to color."],
        ..BASE
    },
    Profile {
        id: "microelect_siembra",
        brand: "Microelect",
        models: "Siembra ME-324T / Siembra Pro ME-350S",
        seed_unit: SeedUnit::PerMeter,
        notes: &["Seed in seeds per metre, with the row spacing set on the unit."],
        ..BASE
    },
    // -----------------------------------------------------------------
    // Proprietary formats (these monitors don't read shapefiles): see
    // `rx/native/`.
    // -----------------------------------------------------------------
    Profile {
        id: "verion_vcom",
        brand: "Verion",
        models: "Vcom 7.0 / Vcom 10.0",
        name_max: 32,
        columns: Columns::Free,
        seed_unit: SeedUnit::Per10m,
        seed_decimals: 2,
        other_decimals: 2,
        native: Some(super::native::VERION_VCOM),
        notes: &[
            "Copy the whole field folder to the card or USB drive: it holds product1, product2… (.map, .dat and .bmp). Don't rename the files.",
            "In the planting software, Product 1 = seed (seeds per 10 m) and Products 2 and 3 = fertilizers (kg/ha). In the fertilizing or spraying software, Product 1 is the first input: choose it in «Software del Vcom».",
            "It is a grid of about 11 × 9 m, like the one Agromapas 4.0 builds.",
        ],
        ..BASE
    },
    Profile {
        id: "controlagro_4500",
        brand: "ControlAgro (SIID)",
        models: "CAS 4500 (v1.15, v1.15 EX and earlier than 1.15)",
        name_style: NameStyle::Dos83,
        name_max: 8,
        columns: Columns::Named(&[
            Slot { name: "SIE1", kind: ProductKind::Seed, label: "Seeding 1 (seeds/m)" },
            Slot { name: "SIE2", kind: ProductKind::Seed, label: "Seeding 2 (seeds/m)" },
            Slot { name: "FER1", kind: ProductKind::Other, label: "Fertilizer 1 (kg/ha)" },
            Slot { name: "FER2", kind: ProductKind::Other, label: "Fertilizer 2 (kg/ha)" },
        ]),
        seed_unit: SeedUnit::PerMeter,
        seed_decimals: 1,
        other_decimals: 1,
        native: Some(super::native::CONTROLAGRO_SFV),
        notes: &[
            "Copy the .sfv to the root of the 2 GB SD card (the CAS 4500 accepts no other). There can be several .sfv files: the monitor asks you to pick one with keys 1 to 6.",
            "With a variable-rate gearbox, leave FACT. SIEMBRA at 0 so it takes the rate from the map.",
            "Version earlier than 1.15: the planter data (width, spacing, rows and loads) must match what the monitor has set.",
            "If the file exceeds the version's limit, edges are simplified automatically and you are warned.",
        ],
        ..BASE
    },
    Profile {
        id: "cnh_cn1",
        brand: "Case IH / New Holland",
        models: "AFS Pro 600 / IntelliView III (and Pro 700 / IntelliView IV with firmware before v32)",
        name_max: 18,
        columns: Columns::Free,
        seed_unit: SeedUnit::PerHa,
        seed_decimals: 0,
        other_decimals: 1,
        native: Some(super::native::CNH_CN1),
        notes: &[
            "Archive the monitor's data first. Copy the whole .cn1 folder to the root of the USB drive, with no other .cn1 next to it; don't rename it or remove files from it.",
            "On the display it shows up as Cliente › Campo › Lote (client › farm › field; the field is the prescription name).",
            "Up to 499 polygons and 2000 points per polygon (a polygon with more is simplified automatically). Names without accents, up to 18 characters.",
        ],
        ..BASE
    },
    Profile {
        id: "tim_srm",
        brand: "TIM (and Agrometal)",
        models: "CS-Oro Color GPS / CS-Oro Max / TS-Oro Droid",
        columns: Columns::Free,
        seed_unit: SeedUnit::Per10m,
        seed_decimals: 2,
        other_decimals: 2,
        native: Some(super::native::TIM_SRM),
        notes: &[
            "Copy the .srm to the root of the memory card. On the TS-Oro Droid, share it to the app and choose it in Ajustes › Dosificación › Fuente de Datos › Mapa.",
            "Product 1 = seed (seeds per 10 m). The other inputs start at the channel chosen in the options: first check how the channels are configured on that unit.",
            "As in proMAP, the rate is stored in steps: the monitor may read slightly more than requested (40 kg/ha reads as 41).",
        ],
        ..BASE
    },
    Profile {
        id: "dye_terra",
        brand: "D&E",
        models: "Terra 5200 (and 5100 with VRT enabled)",
        name_style: NameStyle::Dos83,
        name_max: 8,
        columns: Columns::Fixed(&[
            Slot { name: "CANAL1", kind: ProductKind::Seed, label: "Channel 1: seed (thousand seeds/ha)" },
            Slot { name: "CANAL2", kind: ProductKind::Other, label: "Channel 2: fertilizer (kg/ha)" },
        ]),
        seed_unit: SeedUnit::ThousandPerHa,
        seed_decimals: 0,
        other_decimals: 0,
        max_rates: Some(16),
        native: Some(super::native::DYE_PRE),
        notes: &[
            "Copy the .pre to the root of the D&E Compact Flash card. On power-up, the console offers the file to work in VRT mode.",
            "Seed in thousand seeds/ha, no decimals: 70,000 seeds/ha is written as 70.",
            "The 5100 needs the D&E activation code for variable rate.",
            "It is a grid with cells as wide as the «trocha» (track width), the same value Visual Map asks for.",
        ],
        ..BASE
    },
    Profile {
        id: "dye_nitro",
        brand: "D&E",
        models: "Nitro 7200 (fertilizing)",
        name_style: NameStyle::Dos83,
        name_max: 8,
        columns: Columns::Named(&[Slot { name: "CANAL1", kind: ProductKind::Other, label: "Fertilizer (kg/ha)" }]),
        other_decimals: 0,
        max_rates: Some(16),
        native: Some(super::native::DYE_PRE),
        notes: &["Copy the .pre to the root of the D&E Compact Flash card and start in VRT mode.", "Rate in kg/ha, no decimals."],
        ..BASE
    },
    Profile {
        id: "dye_aqua",
        brand: "D&E",
        models: "Aqua 6200 (and 6100 with VRT enabled)",
        name_style: NameStyle::Dos83,
        name_max: 8,
        columns: Columns::Named(&[Slot { name: "CANAL1", kind: ProductKind::Other, label: "Spray mix (l/ha)" }]),
        other_decimals: 0,
        max_rates: Some(16),
        native: Some(super::native::DYE_PRE),
        other_unit: "l/ha",
        notes: &["Copy the .pre to the root of the D&E Compact Flash card and start in VRT mode.", "Rate in l/ha, no decimals."],
        ..BASE
    },
    Profile {
        id: "isoxml",
        brand: "ISOBUS (ISOXML)",
        models: "AGCO C3000 / MF Datatronic 5 / Valtra SmartTouch · Case IH / NH AFS Pro 700 / IntelliView IV · Kuhn CCI 800 / 1200 · other ISOBUS terminals",
        name_max: 32,
        columns: Columns::Free,
        seed_unit: SeedUnit::PerHa,
        seed_decimals: 0,
        other_decimals: 1,
        native: Some(super::native::ISOXML),
        notes: &[
            "Copy the TASKDATA folder to the root of the USB drive. Only one TASKDATA folder per USB drive: exporting another field replaces it.",
            "On the terminal, open the task in the Task Controller with the ISOBUS implement connected.",
            "Valtra wants the folder compressed: choose ZIP in the options.",
            "If the terminal rejects the file, try version 4 or the polygon map.",
        ],
        ..BASE
    },
];

pub fn find(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

// ---------------------------------------------------------------------
// File name
// ---------------------------------------------------------------------

fn strip_accent(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
        'Á' | 'À' | 'Â' | 'Ä' | 'Ã' => 'A',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'É' | 'È' | 'Ê' | 'Ë' => 'E',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'Í' | 'Ì' | 'Î' | 'Ï' => 'I',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => 'O',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'Ú' | 'Ù' | 'Û' | 'Ü' => 'U',
        'ñ' => 'n',
        'Ñ' => 'N',
        'ç' => 'c',
        'Ç' => 'C',
        other => other,
    }
}

/// A file name the monitor accepts: no spaces, accents, ñ, periods or commas
/// (the general rule across monitors), and within the profile's maximum length.
pub fn file_name_for(profile: &Profile, wanted: &str) -> String {
    let mut out = String::new();
    for c in wanted.chars().map(strip_accent) {
        match profile.name_style {
            NameStyle::Dos83 => {
                if c.is_ascii_alphanumeric() {
                    out.push(c.to_ascii_uppercase());
                }
            }
            NameStyle::Safe => {
                if c.is_ascii_alphanumeric() || c == '-' {
                    out.push(c);
                } else if !out.ends_with('_') && !out.is_empty() {
                    out.push('_');
                }
            }
        }
    }
    let mut out: String = out.trim_matches('_').chars().take(profile.name_max).collect();
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        out = match profile.name_style {
            NameStyle::Dos83 => "PRESCRI1".to_string(),
            NameStyle::Safe => "prescripcion".chars().take(profile.name_max).collect(),
        };
    }
    out
}

/// Suggested name based on the prescription's: if it contains "Lote ..."
/// (Spanish for "field", as prescriptions usually name them), from there on (what
/// identifies the field on the farm); otherwise the whole name.
pub fn suggested_name(profile: &Profile, rx_name: &str) -> String {
    let lower = rx_name.to_lowercase();
    let from_field = lower.rfind("lote").map(|i| &rx_name[i..]).filter(|s| s.len() > 4);
    file_name_for(profile, from_field.unwrap_or(rx_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_ids_are_unique_and_columns_fit_in_a_dbf() {
        let mut ids: Vec<&str> = PROFILES.iter().map(|p| p.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), PROFILES.len());
        for p in PROFILES {
            if let Columns::Fixed(slots) | Columns::Named(slots) = p.columns {
                assert!(slots.iter().all(|s| s.name.len() <= 10), "{}", p.id);
            }
        }
    }

    #[test]
    fn file_names_follow_each_monitor_rules() {
        let generic = find("generic").unwrap();
        assert_eq!(file_name_for(generic, "PV_S_F_MZ_Lote 12A"), "PV_S_F_MZ_Lote_12A");
        assert_eq!(file_name_for(generic, "Lote 12, Peñón (año 2026).v2"), "Lote_12_Penon_ano_20");
        let cuffia = find("cuffia_ag9500").unwrap();
        assert_eq!(file_name_for(cuffia, "Lote 12A"), "LOTE12A");
        assert_eq!(file_name_for(cuffia, "¿?"), "PRESCRI1");
        assert_eq!(suggested_name(generic, "PV_S_F_MZ_Lote 12A"), "Lote_12A");
        assert_eq!(suggested_name(cuffia, "PV_S_F_MZ_Lote 12A"), "LOTE12A");
        let pp = find("precision_planting").unwrap();
        assert_eq!(suggested_name(pp, "North field"), "North_field");
    }
}
