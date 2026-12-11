//! Prescriptions in proprietary formats, for monitors that do not read
//! shapefiles. Each format has its own module, which documents the file
//! layout and follows the contract in [`api`].

pub mod api;
pub mod cnh_cn1;
pub mod controlagro_sfv;
pub mod dye_pre;
pub mod isoxml;
pub mod tim_srm;
pub mod verion_vcom;

use api::{Param, WriteFn};

/// How a profile writes its prescription when it is not a shapefile.
#[derive(Clone, Copy, Debug)]
pub struct Native {
    pub write: WriteFn,
    pub params: &'static [Param],
    /// Files it generates, shown before exporting (`{name}` = the chosen
    /// name).
    pub files: &'static [&'static str],
}

pub const VERION_VCOM: Native = Native {
    write: verion_vcom::write,
    params: verion_vcom::PARAMS,
    files: &["{name}/product1.map", "{name}/product1.dat", "{name}/product1.bmp"],
};

pub const CONTROLAGRO_SFV: Native =
    Native { write: controlagro_sfv::write, params: controlagro_sfv::PARAMS, files: &["{name}.sfv"] };

pub const CNH_CN1: Native =
    Native { write: cnh_cn1::write, params: cnh_cn1::PARAMS, files: &["XXXXXXXX.cn1/ (full Voyager 2 card folder)"] };

pub const TIM_SRM: Native = Native { write: tim_srm::write, params: tim_srm::PARAMS, files: &["{name}.srm"] };

pub const DYE_PRE: Native = Native { write: dye_pre::write, params: dye_pre::PARAMS, files: &["{name}.pre"] };

pub const ISOXML: Native = Native {
    write: isoxml::write,
    params: isoxml::PARAMS,
    files: &["TASKDATA/TASKDATA.XML", "TASKDATA/GRD00001.BIN"],
};
