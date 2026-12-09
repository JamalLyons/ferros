//! Launch working-directory and environment fixture program.
//!
//! Prints `cwd=<dir>` and `env:<key>=<value>` (or `<unset>`) for each environment
//! variable name passed as a command-line argument.
//!
//! Functions:
//! - `main`

fn main()
{
    let cwd = std::env::current_dir().expect("current_dir");
    println!("cwd={}", cwd.display());
    for key in std::env::args().skip(1) {
        if key.starts_with("--ferros-test-id=") {
            continue;
        }
        match std::env::var(&key) {
            Ok(value) => println!("env:{key}={value}"),
            Err(_) => println!("env:{key}=<unset>"),
        }
    }
}
