my_macro::make_answer!(16);

fn main()
{
    println!("answer={} tag={}", answer(), option_env!("BUILD_TAG").unwrap_or("none"));
}
