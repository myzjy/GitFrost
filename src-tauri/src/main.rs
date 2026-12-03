// No console window in release builds (Windows).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // An interactive rebase runs git with this executable as its editor: git
    // re-enters here to install the prepared todo list and to rewrite messages.
    // Anything else falls through and starts the application.
    if let Some(code) = gitfrost_git::editor::run_from_args() {
        std::process::exit(code);
    }

    gitfrost_lib::run()
}
