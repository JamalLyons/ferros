extern crate proc_macro;
use proc_macro::TokenStream;

fn compute_answer(base: i32) -> i32 {
    let doubled = base * 2;
    let adjusted = doubled + 10;
    adjusted
}

#[proc_macro]
pub fn make_answer(input: TokenStream) -> TokenStream {
    let text = input.to_string();
    let n: i32 = text.trim().parse().unwrap_or(16);
    let ans = compute_answer(n);
    format!("fn answer() -> i32 {{ {ans} }}").parse().unwrap()
}
