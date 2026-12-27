//! `ferros-check generated ...` and `ferros-check corpus ...`: the programs behind
//! `just generated-check` and `just corpus`, which build it and set `FERROS_BIN`.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode
{
    use std::path::PathBuf;

    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let Some(ferros) = std::env::var_os("FERROS_BIN").map(PathBuf::from) else {
        eprintln!("ferros-check: run it as just generated-check or just corpus");
        return std::process::ExitCode::from(2);
    };
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| "target".into(), PathBuf::from);
    match arguments.split_first() {
        Some((command, rest)) if command == "generated" => ferros_tests::generated::command::main(rest, &ferros, &target),
        Some((command, rest)) if command == "corpus" => ferros_tests::corpus::main(rest, &ferros),
        _ => {
            eprintln!("ferros-check: the first argument is generated or corpus");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main()
{
    eprintln!("ferros-check: ferros debugs programs only on macOS");
    std::process::exit(2);
}
