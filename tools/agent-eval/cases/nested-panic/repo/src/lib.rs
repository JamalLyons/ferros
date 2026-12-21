//! Rolls up scored ledger entries into four quartile buckets.

pub const MAX_SCORE: u32 = 100;

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: u32,
    pub score: u32,
    pub amount: u64,
}

#[derive(Debug, Clone)]
pub struct Account {
    pub name: String,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone)]
pub struct Batch {
    pub id: u32,
    pub accounts: Vec<Account>,
}

/// Rolls up every batch into four score quartiles: `[0..25, 25..50, 50..75, 75..=100]`.
pub fn rollup_batches(batches: &[Batch]) -> [u64; 4] {
    let mut totals = [0u64; 4];
    batches.iter().for_each(|batch| process_batch(batch, &mut totals));
    totals
}

fn process_batch(batch: &Batch, totals: &mut [u64; 4]) {
    batch.accounts.iter().for_each(|account| reconcile_account(batch.id, account, totals));
}

fn reconcile_account(_batch_id: u32, account: &Account, totals: &mut [u64; 4]) {
    account.entries.iter().for_each(|entry| apply_entry(entry, MAX_SCORE, totals));
}

fn apply_entry(entry: &Entry, max_score: u32, totals: &mut [u64; 4]) {
    assign_bucket(entry.score, max_score, entry.amount, totals);
}

fn assign_bucket(score: u32, max_score: u32, amount: u64, buckets: &mut [u64; 4]) {
    let raw_idx = (score as usize * buckets.len()) / max_score as usize;
    let idx = raw_idx.min(buckets.len());
    buckets[idx] += amount;
}

pub fn sample_batches() -> Vec<Batch> {
    vec![
        Batch {
            id: 1,
            accounts: vec![
                Account {
                    name: "north".to_string(),
                    entries: vec![
                        Entry { id: 101, score: 12, amount: 400 },
                        Entry { id: 102, score: 48, amount: 250 },
                    ],
                },
                Account {
                    name: "south".to_string(),
                    entries: vec![
                        Entry { id: 103, score: 63, amount: 300 },
                        Entry { id: 104, score: 85, amount: 150 },
                    ],
                },
            ],
        },
        Batch {
            id: 2,
            accounts: vec![Account {
                name: "west".to_string(),
                entries: vec![
                    Entry { id: 201, score: 25, amount: 100 },
                    Entry { id: 202, score: 100, amount: 500 },
                    Entry { id: 203, score: 74, amount: 200 },
                ],
            }],
        },
    ]
}
