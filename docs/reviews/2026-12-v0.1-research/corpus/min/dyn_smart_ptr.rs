use std::sync::Arc;

trait Greeter: Send + Sync {
    fn greet(&self) -> i32;
}

struct Hello(i32);
impl Greeter for Hello {
    fn greet(&self) -> i32 {
        self.0
    }
}

fn inspect(
    b_single: Box<dyn Greeter>,
    b_multi: Box<dyn Fn() -> i32 + Send + Sync>,
    a_single: Arc<dyn Greeter>,
    a_multi: Arc<dyn Fn() -> i32 + Send + Sync>,
) -> i32 {
    b_single.greet() + b_multi() + a_single.greet() + a_multi()
}

fn main() {
    let ans = inspect(
        Box::new(Hello(10)),
        Box::new(|| 20),
        Arc::new(Hello(30)),
        Arc::new(|| 40),
    );
    println!("ans={ans}");
}
