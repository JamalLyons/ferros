use tokio_lost_sender::run_sync;

fn main() {
    let total = run_sync(vec![10, 20, 30, 40], 12);
    println!("total = {total}");
}
