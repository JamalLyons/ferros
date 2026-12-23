use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Circle { radius: u32 },
    Rect(u32, u32),
    Empty,
}

#[derive(Debug, Clone)]
pub struct Order {
    pub id: u64,
    pub name: String,
    pub tags: Vec<String>,
    pub shape: Shape,
    pub parent: Option<Arc<Order>>,
}

pub trait Area {
    fn area(&self) -> u32;
}

impl Area for Shape {
    fn area(&self) -> u32 {
        match self {
            Shape::Circle { radius } => 3 * radius * radius,
            Shape::Rect(w, h) => {
                let product = w * h;
                product
            }
            Shape::Empty => 0,
        }
    }
}

#[inline(never)]
pub fn generic_sum<T: Copy + Into<u64>>(items: &[T], bias: u64) -> u64 {
    let mut total = bias;
    for item in items {
        let widened: u64 = (*item).into();
        total += widened; // MARK generic_loop
    }
    total
}

#[inline(never)]
pub fn process(order: &Order, scale: u32) -> u64 {
    let area = order.shape.area();
    let scaled = area * scale;
    let label = format!("{}-{}", order.name, scaled);
    let len = label.len() as u64;
    println!("process id={} area={} scaled={} label={} len={}", order.id, area, scaled, label, len); // MARK process
    len + u64::from(scaled)
}

#[inline(never)]
pub fn closure_work(limit: u32) -> Vec<u32> {
    let offset = limit / 2;
    (0..limit)
        .filter(|n| n % 2 == 1)
        .map(|n| {
            let shifted = n + offset;
            shifted * 10 // MARK closure
        })
        .collect()
}

#[inline(never)]
fn parse(text: &str) -> Result<i32, std::num::ParseIntError> {
    let value = text.trim().parse::<i32>()?;
    Ok(value + 1) // MARK parse
}

#[inline(never)]
fn boom(index: usize, data: &[u32]) -> u32 {
    data[index] // MARK boom
}

fn main() {
    let parent = Arc::new(Order {
        id: 1,
        name: "root".to_string(),
        tags: vec![],
        shape: Shape::Empty,
        parent: None,
    });
    let order = Order {
        id: 42,
        name: "widget".to_string(),
        tags: vec!["red".to_string(), "big".to_string()],
        shape: Shape::Rect(6, 7),
        parent: Some(parent.clone()),
    };
    let mut index: HashMap<String, Vec<Order>> = HashMap::new();
    index.insert("k".to_string(), vec![order.clone()]);
    let processed = process(&order, 3); // MARK call_process
    let summed = generic_sum(&[1u32, 2, 3, 4], 100);
    let summed8 = generic_sum(&[5u8, 6], 0);
    let odds = closure_work(6);
    let good = parse(" 41 ");
    let bad = parse("x");
    println!("processed={processed} summed={summed} summed8={summed8} odds={odds:?} good={good:?} bad={bad:?} index={}", index.len()); // MARK main_end
    let handle = std::thread::spawn(move || summed + 1);
    let joined = handle.join().unwrap();
    println!("joined={joined}");
    if std::env::args().nth(1).as_deref() == Some("panic") {
        let v = vec![1, 2, 3];
        println!("{}", boom(joined as usize, &v));
    }
    std::hint::black_box(&order);
}
