my_macro::make_answer!(16);

fn main() {
    println!("answer={} tag={}", answer(), env!("BUILD_TAG"));
}
