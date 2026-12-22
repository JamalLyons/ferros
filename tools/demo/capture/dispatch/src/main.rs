//! Four orders share two packing benches on three Tokio workers. Each order is one task;
//! its await chain is `ship` -> `pack` -> `seal`.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::sleep;

#[inline(never)]
fn weigh(order: u32, crate_no: u32) -> u32
{
    std::hint::black_box(order * 10 + crate_no) // weigh a crate
}

async fn seal(order: u32, crate_no: u32) -> u32
{
    let grams = weigh(order, crate_no);
    sleep(Duration::from_millis(5)).await; // glue dries
    grams
}

async fn pack(order: u32, crates: u32) -> u32
{
    let mut total = 0;
    for crate_no in 1..=crates {
        total += seal(order, crate_no).await;
    }
    total
}

async fn ship(order: u32, benches: Arc<Semaphore>) -> u32
{
    let _bench = benches.acquire().await.expect("benches stay open");
    pack(order, 3).await
}

async fn run() -> u32
{
    let benches = Arc::new(Semaphore::new(2));
    let orders: Vec<_> = (1..=4).map(|order| tokio::spawn(ship(order, benches.clone()))).collect();
    let mut total = 0;
    for order in orders {
        total += order.await.expect("order ships");
    }
    total
}

fn main()
{
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_time()
        .build()
        .expect("Tokio runtime starts");
    println!("shipped {} g", runtime.block_on(run()));
}
