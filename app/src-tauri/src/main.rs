#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == dux_sandbox::FLAG) {
        std::process::exit(dux_sandbox::serve());
    }
    duxcommander_lib::run()
}
