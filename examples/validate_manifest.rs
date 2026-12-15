use std::{env, fs};

fn main() {
    let path = env::args()
        .nth(1)
        .expect("usage: validate_manifest <path/to/sunrise-mod.toml>");
    let text = fs::read_to_string(&path).unwrap_or_else(|error| {
        eprintln!("validate_manifest: {path}: {error}");
        std::process::exit(1);
    });
    match sunrise_mod_package::Manifest::parse_detailed(&text) {
        Ok(_) => println!("valid: {path}"),
        Err(error) => {
            eprintln!("invalid: {path}: {error}");
            std::process::exit(1);
        }
    }
}
