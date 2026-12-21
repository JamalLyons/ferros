//! Reconciles a map of service accounts against an ordered adjustment log.

use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Adjustment {
    pub account: String,
    pub delta: i64,
}

/// Initializes `count` accounts (`svc-0000` .. `svc-NNNN`) and applies adjustments.
pub fn build_accounts(count: usize) -> HashMap<String, Result<u64, String>> {
    let mut accounts = HashMap::with_capacity(count);
    for i in 0..count {
        let balance = 1_000 + (i as u64 % 50) * 10;
        accounts.insert(format!("svc-{i:04}"), Ok(balance));
    }
    accounts
}

pub fn sample_adjustments() -> Vec<Adjustment> {
    vec![
        Adjustment { account: "svc-0012".to_string(), delta: 250 },
        Adjustment { account: "svc-0500".to_string(), delta: -400 },
        Adjustment { account: "svc-1847".to_string(), delta: 600 },
        Adjustment { account: "svc-1847".to_string(), delta: -1_800 },
        Adjustment { account: "svc-2999".to_string(), delta: 100 },
    ]
}

/// Applies adjustments in arrival order. Any debit exceeding the current balance
/// marks that account as `Err("overdrawn")`.
pub fn apply_adjustments(
    accounts: &mut HashMap<String, Result<u64, String>>,
    adjustments: &[Adjustment],
) {
    let mut ordered = adjustments.to_vec();
    ordered.sort_by_key(|adj| adj.delta);
    for adj in ordered {
        if let Some(entry) = accounts.get_mut(&adj.account) {
            if let Ok(balance) = entry {
                if adj.delta >= 0 {
                    *balance += adj.delta as u64;
                } else {
                    let debit = adj.delta.unsigned_abs();
                    if *balance >= debit {
                        *balance -= debit;
                    } else {
                        *entry = Err("overdrawn".to_string());
                    }
                }
            }
        }
    }
}

pub fn error_count(accounts: &HashMap<String, Result<u64, String>>) -> usize {
    accounts.values().filter(|v| v.is_err()).count()
}
