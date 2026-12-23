mod inner {
    #[inline(never)]
    pub fn work(x: i32) -> i32 {
        x * 3 + 1
    }
}

fn main() {
    println!("work={}", inner::work(14));
}
