use std::fmt;
pub trait Shape { fn area(&self) -> f64; fn name(&self) -> String { "shape".into() } }
#[derive(Debug, Clone, PartialEq)] pub struct Sq { side: f64 }
pub struct Circle { r: f64 }
#[derive(Debug)] pub struct Wrap<T> { inner: T }
#[derive(Debug, Clone, Copy)] pub struct Unused { n: u32 }
impl Shape for Sq { fn area(&self) -> f64 { self.side * self.side } }
impl Shape for Circle { fn area(&self) -> f64 { 3.14 * self.r * self.r } }
impl fmt::Display for Circle { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "circle {}", self.r) } }
impl<T: Shape> Shape for Wrap<T> { fn area(&self) -> f64 { self.inner.area() } }
fn stop() {}
fn main() {
    let sq = Sq { side: 2.0 };
    let ci = Circle { r: 1.0 };
    let wr = Wrap { inner: sq.clone() };
    let un = Unused { n: 3 };
    let dy: Box<dyn Shape> = Box::new(Circle { r: 4.0 });
    stop();
    println!("{sq:?} {ci} {} {} {} {}", wr.area(), dy.area(), un.n, dy.name());
}
