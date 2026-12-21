use map_err_entry::{apply_adjustments, build_accounts, error_count, sample_adjustments};

fn main() {
    let mut accounts = build_accounts(3_000);
    let adjustments = sample_adjustments();
    apply_adjustments(&mut accounts, &adjustments);
    let errors = error_count(&accounts);
    if errors > 0 {
        eprintln!("audit failed: {errors} error entry in {} accounts", accounts.len());
        std::process::exit(1);
    }
    println!("ok: {} accounts reconciled", accounts.len());
}
