// No console window in release builds (Windows).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    gitfrost_lib::run()
}
