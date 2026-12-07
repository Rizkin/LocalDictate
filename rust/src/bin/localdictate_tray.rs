#![windows_subsystem = "windows"]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    std::process::exit(localdictate::app::run_cli(&args, true));
}
