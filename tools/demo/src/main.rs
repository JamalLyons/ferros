mod pricing;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{env, fs, process};

use libloading::{Library, Symbol};
use pricing::{Customer, Item, Money, Order, price_all};

fn price_table() -> HashMap<String, Money>
{
    HashMap::from([
        ("BOLT-M6".into(), 120),
        ("NUT-M6".into(), 80),
        ("WASHER-10".into(), 50),
        ("CABLE-2M".into(), 1450),
        ("VALVE-BR".into(), 3200),
        ("GASKET-4".into(), 640),
    ])
}

fn parse_customer(raw: &str) -> Customer
{
    match raw.split_once(':') {
        Some(("wholesale", tier)) => Customer::Wholesale {
            tier: tier.parse().expect("valid wholesale tier"),
        },
        _ => Customer::Retail,
    }
}

fn load_orders(path: &Path) -> (Vec<Order>, Vec<Order>)
{
    let text = fs::read_to_string(path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let mut standard: Vec<Order> = Vec::new();
    let mut rush: Vec<Order> = Vec::new();

    for line in text.lines().skip(1) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split(',').collect();
        let (batch, id, customer, sku, qty, unit, note) = (
            cols[0],
            cols[1].parse::<u32>().expect("order id"),
            parse_customer(cols[2]),
            cols[3].to_string(),
            cols[4].parse::<i32>().expect("quantity"),
            cols[5].parse::<Money>().expect("unit price"),
            cols.get(6).copied().unwrap_or("").trim(),
        );

        let target = if batch == "rush" { &mut rush } else { &mut standard };
        let item = Item { sku, qty, unit };
        if let Some(existing) = target.iter_mut().find(|o| o.id == id) {
            existing.items.push(item);
        } else {
            let notes = (!note.is_empty()).then(|| note.to_string());
            target.push(Order {
                id,
                customer,
                items: vec![item],
                notes,
            });
        }
    }
    (standard, rush)
}

fn find_tax_plugin() -> PathBuf
{
    if let Some(path) = env::var_os("SHIPYARD_TAX_PLUGIN") {
        return PathBuf::from(path);
    }
    // The copy next to the executable and the `build.rs` copy can differ after a
    // partial rebuild; load whichever was built last.
    let mut candidates = vec![PathBuf::from(env!("SHIPYARD_TAX_BUILD_PATH"))];
    if let Some(dir) = env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        candidates.push(dir.join("libshipyard_tax.dylib"));
    }

    let modified = |p: &PathBuf| p.metadata().and_then(|m| m.modified()).ok();
    candidates
        .into_iter()
        .filter(|p| modified(p).is_some())
        .max_by_key(modified)
        .unwrap_or_else(|| {
            eprintln!("shipyard: libshipyard_tax.dylib not found");
            process::exit(3);
        })
}

fn compute_tax(region: u8, subtotal: Money) -> Money
{
    let plugin_path = find_tax_plugin();
    // SAFETY: `libshipyard_tax.dylib` is built from `tax/src/lib.rs` in this workspace
    // and exports `extern "C" fn shipyard_tax_rate(u8, i64) -> i64`.
    unsafe {
        let lib = Library::new(&plugin_path).unwrap_or_else(|err| panic!("failed to load {}: {err}", plugin_path.display()));
        let rate_fn: Symbol<'_, unsafe extern "C" fn(u8, i64) -> i64> =
            lib.get(b"shipyard_tax_rate\0").expect("symbol shipyard_tax_rate");
        rate_fn(region, subtotal)
    }
}

fn format_money(cents: Money) -> String
{
    format!("${}.{:02}", cents / 100, (cents % 100).abs())
}

fn main()
{
    let Some(csv_path) = env::args().nth(1) else {
        eprintln!("usage: shipyard <orders.csv>");
        process::exit(2);
    };

    let prices = price_table();
    let (standard, rush) = load_orders(Path::new(&csv_path));

    let subtotal = price_all(&standard, &prices); // parallel batch
    println!("standard: {} orders, subtotal {}", standard.len(), format_money(subtotal));

    let tax = compute_tax(1, subtotal);
    println!(
        "tax:      {}  grand total: {}",
        format_money(tax),
        format_money(subtotal + tax)
    );

    let rush_total = price_all(&rush, &prices);
    println!("rush:     {} orders, subtotal {}", rush.len(), format_money(rush_total));
}
