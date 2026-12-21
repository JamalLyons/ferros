use nested_panic::{Account, Batch, Entry, MAX_SCORE, rollup_batches, sample_batches};

#[test]
fn sample_batches_rollup() {
    let totals = rollup_batches(&sample_batches());
    assert_eq!(totals, [400, 350, 500, 650]);
}

#[test]
fn boundary_scores_land_in_valid_buckets() {
    let batches = vec![Batch {
        id: 9,
        accounts: vec![Account {
            name: "edge".to_string(),
            entries: vec![
                Entry { id: 1, score: 0, amount: 10 },
                Entry { id: 2, score: 24, amount: 20 },
                Entry { id: 3, score: 25, amount: 30 },
                Entry { id: 4, score: 75, amount: 40 },
                Entry { id: 5, score: MAX_SCORE, amount: 50 },
                Entry { id: 6, score: MAX_SCORE + 20, amount: 60 },
            ],
        }],
    }];
    assert_eq!(rollup_batches(&batches), [30, 30, 0, 150]);
}
