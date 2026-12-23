#[cfg(feature = "with")]
fn main() { let a = std::env::args().nth(1).unwrap_or("v.len() > 2 && p.x + 1 == 5".into()); let t = std::time::Instant::now(); match syn::parse_str::<syn::Expr>(&a) { Ok(e) => println!("ok {} {:?}", matches!(e, syn::Expr::Binary(_)), t.elapsed()), Err(e) => println!("{e}") } }
#[cfg(not(feature = "with"))]
fn main() { let a = std::env::args().nth(1).unwrap_or("x".into()); println!("ok {a}") }
