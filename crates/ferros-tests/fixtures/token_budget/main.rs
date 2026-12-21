//! Multi-mode fixture for the golden token-budget benchmark (#1267).
//!
//! Each CLI argument selects one of the six review sessions from epic #1259:
//! - `nested-panic`: nested call chain that panics with locals at every level
//! - `vec-invariant`: loop over a `Vec<i64>` maintaining invariant locals
//! - `large-hashmap`: 3,000-entry `HashMap<String, i64>` with a target key
//! - `stuck-tokio`: deterministic Tokio runtime with parked workers and a stuck task
//! - `nested-generics`: deeply nested generic Rust types in locals
//! - `twenty-line-step`: 20 consecutive executable lines mutating an accumulator

#[cfg(target_os = "macos")]
mod scenarios
{
    use std::collections::{BTreeMap, HashMap};
    use std::hint::black_box;
    use std::sync::Arc;

    use tokio::sync::{mpsc, oneshot};

    /// Entry point dispatching the selected scenario name.
    pub fn run()
    {
        let scenario = std::env::args().nth(1).unwrap_or_default();
        match scenario.as_str() {
            "nested-panic" => run_nested_panic(),
            "vec-invariant" => run_vec_invariant(),
            "large-hashmap" => run_large_hashmap(),
            "stuck-tokio" => run_stuck_tokio(),
            "nested-generics" => run_nested_generics(),
            "twenty-line-step" => run_twenty_line_step(),
            other => panic!("unknown token_budget scenario: {other:?}"),
        }
    }

    // ---- 1. Nested panic ----

    #[inline(never)]
    fn run_nested_panic()
    {
        let batch_id = black_box(42_u64);
        let raw_count = black_box(16_usize);
        let result = parse_batch(batch_id, raw_count);
        black_box(result);
    }

    #[inline(never)]
    fn parse_batch(batch_id: u64, raw_count: usize) -> u64
    {
        let label = black_box("batch-alpha");
        let record_idx = black_box(7_usize);
        let numerator = black_box(batch_id * 100 + raw_count as u64);
        let divisor = black_box(0_u32);
        process_record(record_idx, label, numerator, divisor)
    }

    #[inline(never)]
    fn process_record(record_idx: usize, label: &str, numerator: u64, divisor: u32) -> u64
    {
        let weight = black_box(3_u64);
        let scaled = black_box(numerator.saturating_mul(weight));
        compute_ratio(record_idx, label, scaled, divisor)
    }

    #[expect(clippy::large_stack_arrays, reason = "assert! format args live on the stack")]
    #[inline(never)]
    fn compute_ratio(record_idx: usize, label: &str, numerator: u64, divisor: u32) -> u64
    {
        let bias = black_box(1_u64);
        assert!(
            divisor != 0,
            "division by zero in {label} record {record_idx}: {numerator} / {divisor} (bias {bias})"
        );
        numerator / u64::from(divisor) + bias
    }

    // ---- 2. Vec loop invariant ----

    #[inline(never)]
    fn run_vec_invariant()
    {
        let items: Vec<i64> = (1..=16).map(|n| n * 10 - 5).collect();
        let expected_floor = black_box(0_i64);
        let mut running_sum = black_box(0_i64);
        let mut window_max = black_box(i64::MIN);
        let mut violations = black_box(0_usize);

        for (idx, &value) in items.iter().enumerate() {
            running_sum += value;
            if value > window_max {
                window_max = value;
            }
            if running_sum < expected_floor {
                violations += 1;
            }
            black_box((idx, running_sum, window_max, violations)); // BREAK: vec_loop_hit
        }

        black_box((items.len(), running_sum, window_max, violations));
    }

    // ---- 3. 3,000-entry HashMap ----

    #[inline(never)]
    fn run_large_hashmap()
    {
        let mut map: HashMap<String, i64> = HashMap::with_capacity(3_000);
        for i in 0..3_000_usize {
            let key = format!("key_{i:04}");
            let value = if i == 1_500 { -1 } else { i64::try_from(i * 3).unwrap_or(0) };
            map.insert(key, value);
        }
        let target_key = black_box("key_1500");
        let len = black_box(map.len()); // BREAK: large_hashmap_inspect
        black_box((target_key, len, map.get(target_key)));
    }

    // ---- 4. Stuck Tokio task ----

    #[inline(never)]
    async fn worker_inner(worker_id: u32, wake: oneshot::Receiver<u32>) -> u32
    {
        let scaled = worker_id * 10;
        let reply = wake.await.unwrap_or(0); // BREAK: tokio_worker_inner
        scaled + reply
    }

    #[inline(never)]
    async fn worker_outer(worker_id: u32, ready: mpsc::UnboundedSender<u32>, wake: oneshot::Receiver<u32>) -> u32
    {
        let _ = ready.send(worker_id);
        let value = worker_inner(worker_id, wake).await; // BREAK: tokio_worker_outer
        value + 1
    }

    #[inline(never)]
    async fn await_lost_reply(request_id: u64, reply: oneshot::Receiver<u64>) -> u64
    {
        let attempts = black_box(1_u32);
        let answer = reply.await.unwrap_or(0); // BREAK: tokio_stuck_inner
        request_id + answer + u64::from(attempts)
    }

    #[inline(never)]
    async fn stuck_request(request_id: u64, ready: mpsc::UnboundedSender<u32>, reply: oneshot::Receiver<u64>) -> u64
    {
        let _ = ready.send(99);
        await_lost_reply(request_id, reply).await // BREAK: tokio_stuck_outer
    }

    #[inline(never)]
    fn stuck_tokio_inspect(parked_workers: usize) -> usize
    {
        black_box(parked_workers) // BREAK: stuck_tokio_inspect
    }

    #[inline(never)]
    #[expect(clippy::unused_async, reason = "root future of the inspector task")]
    async fn inspect_runtime(parked_workers: usize) -> usize
    {
        stuck_tokio_inspect(parked_workers)
    }

    #[inline(never)]
    fn run_stuck_tokio()
    {
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        runtime.block_on(async {
            const WORKERS: u32 = 5;
            let (ready, mut started) = mpsc::unbounded_channel();
            let mut wakers = Vec::new();
            let mut tasks = Vec::new();

            for worker_id in 0..WORKERS {
                let (tx, rx) = oneshot::channel();
                wakers.push(tx);
                tasks.push(tokio::spawn(worker_outer(worker_id, ready.clone(), rx)));
            }

            let (stuck_tx, stuck_rx) = oneshot::channel();
            let stuck_handle = tokio::spawn(stuck_request(404, ready.clone(), stuck_rx));

            for _ in 0..=WORKERS {
                started.recv().await;
            }
            tokio::task::yield_now().await;

            let seen = tokio::spawn(inspect_runtime(WORKERS as usize)).await.unwrap_or(0);

            for (idx, tx) in (0_u32..).zip(wakers) {
                let _ = tx.send(idx);
            }
            let _ = stuck_tx.send(1);
            let mut total = seen as u64;
            for task in tasks {
                total += u64::from(task.await.unwrap_or(0));
            }
            total += stuck_handle.await.unwrap_or(0);
            black_box(total);
        });
    }

    // ---- 5. Nested generics ----

    #[expect(dead_code, reason = "fields exist for DWARF type and value inspection")]
    #[derive(Debug)]
    struct Node<T>
    {
        id: u32,
        payload: T,
    }

    #[expect(dead_code, reason = "fields exist for DWARF type and value inspection")]
    #[derive(Debug)]
    struct Pair<A, B>
    {
        left: A,
        right: B,
    }

    type InnerMap = BTreeMap<String, Box<Pair<Arc<Node<u64>>, Vec<Option<i32>>>>>;
    type GenericChain = Option<Result<Vec<InnerMap>, String>>;
    type GenericLookup = BTreeMap<String, Option<Pair<Vec<Node<u32>>, Result<Arc<String>, u16>>>>;

    #[inline(never)]
    fn run_nested_generics()
    {
        let mut inner_map = InnerMap::new();
        inner_map.insert(
            "alpha".to_owned(),
            Box::new(Pair {
                left: Arc::new(Node { id: 1, payload: 100 }),
                right: vec![Some(10), None, Some(30)],
            }),
        );
        let chain: GenericChain = Some(Ok(vec![inner_map]));

        let mut lookup: GenericLookup = BTreeMap::new();
        lookup.insert(
            "primary".to_owned(),
            Some(Pair {
                left: vec![Node { id: 7, payload: 70 }],
                right: Ok(Arc::new("ready".to_owned())),
            }),
        );
        let cursor = black_box(2_usize);
        let active = black_box(true);
        black_box((&chain, &lookup, cursor, active)); // BREAK: nested_generics_inspect
    }

    // ---- 6. 20-line stepping ----

    #[inline(never)]
    fn run_twenty_line_step()
    {
        let mut acc = black_box(10_i64);
        let mut step_count = black_box(0_u32);
        let mut delta = black_box(3_i64);
        let threshold = black_box(250_i64);
        let mut checksum = black_box(0x55_u64);
        let phase = black_box("accumulate");

        acc += delta; // BREAK: step_start
        step_count += 1;
        checksum = checksum.wrapping_add(1);
        delta += 2;
        acc += delta;
        step_count += 1;
        checksum = checksum.wrapping_add(2);
        delta += 2;
        acc += delta;
        step_count += 1;
        checksum = checksum.wrapping_add(3);
        delta += 2;
        acc += delta;
        step_count += 1;
        checksum = checksum.wrapping_add(4);
        delta += 2;
        acc += delta;
        step_count += 1;
        checksum = checksum.wrapping_add(5);
        delta += 2;
        acc += delta;

        black_box((acc, step_count, delta, threshold, checksum, phase));
    }
}

#[cfg(target_os = "macos")]
fn main()
{
    scenarios::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}
