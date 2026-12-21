use nested_panic::{rollup_batches, sample_batches};

fn main() {
    let totals = rollup_batches(&sample_batches());
    println!("buckets: {totals:?}");
}
