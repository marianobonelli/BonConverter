// Prevents the extra console window on Windows release builds; dev/debug keeps it to show logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    bonconverter_lib::run();
}
