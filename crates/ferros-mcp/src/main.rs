//! `ferros-mcp`: a Model Context Protocol server over stdio that debugs Rust programs by
//! driving `ferros rpc`.
//!
//! MCP clients (coding agents, editors) start this binary and call its tools: `launch`,
//! `attach`, `break`, `continue`, `step_over`, `step_into`, `step_out`, `wait`,
//! `interrupt`, `backtrace`, `locals`, `print`, `command` and `quit` ([`tools`]). Each
//! session is a `ferros rpc launch|attach` child process ([`session`]), so the debugger
//! entitlement macOS requires stays on the signed `ferros` binary; this process needs
//! none and uses no platform API.
//!
//! The `ferros` binary is, in order: `--ferros <path>`, `FERROS_BIN`, a `ferros` next to
//! this executable (as the Homebrew formula installs them), then `ferros` on `PATH`.

mod server;
mod session;
mod tools;

#[cfg(test)]
mod tests;

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = concat!(
    "ferros-mcp: Model Context Protocol server for the ferros debugger (stdio transport)\n",
    "\n",
    "Usage: ferros-mcp [--ferros <path>]\n",
    "\n",
    "Options:\n",
    "  --ferros <path>  The ferros binary to run (default: FERROS_BIN, then a\n",
    "                   ferros next to this binary, then ferros on PATH)\n",
    "  -h, --help       Print this help\n",
    "  -V, --version    Print the version\n",
    "\n",
    "An MCP client starts ferros-mcp and speaks JSON-RPC 2.0 on its stdin and stdout.\n",
    "Docs: https://ferros.jamallyons.com/docs/agents/\n",
);

fn main() -> ExitCode
{
    let mut ferros = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Some("-V" | "--version") => {
                println!("ferros-mcp {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Some("--ferros") => {
                let Some(path) = args.next() else {
                    eprintln!("ferros-mcp: --ferros needs a path");
                    return ExitCode::from(2);
                };
                ferros = Some(PathBuf::from(path));
            }
            _ => {
                eprintln!("ferros-mcp: unexpected argument {}\n\n{USAGE}", arg.to_string_lossy());
                return ExitCode::from(2);
            }
        }
    }
    let ferros = ferros.unwrap_or_else(default_ferros);
    let mut server = server::Server::new(tools::Tools::new(ferros));
    let stdin = BufReader::new(io::stdin().lock());
    match server.serve(stdin, io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ferros-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `FERROS_BIN`, else a `ferros` beside this executable, else `ferros` (found on `PATH`).
fn default_ferros() -> PathBuf
{
    if let Some(path) = std::env::var_os("FERROS_BIN") {
        return PathBuf::from(path);
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("ferros")))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("ferros"))
}
