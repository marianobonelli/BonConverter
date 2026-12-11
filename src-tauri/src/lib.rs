mod commands;
mod engine;
mod formats;
mod fsindex;
mod model;
mod rx;
mod shapefile;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            commands::pick_folder,
            commands::pick_output_folder,
            commands::pick_rx_file,
            commands::path_kind,
            commands::default_output_dir,
            commands::scan_folder,
            commands::convert,
            commands::cancel_conversion,
            commands::preview_group,
            commands::open_folder,
            commands::reveal_path,
            commands::about_info,
            commands::rx_load,
            commands::rx_profiles,
            commands::rx_suggested_name,
            commands::rx_geometry,
            commands::rx_plan,
            commands::rx_export,
        ])
        .run(tauri::generate_context!())
        .expect("error while running BonConverter");
}
