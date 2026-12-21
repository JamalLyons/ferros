use map_err_entry::{
    Adjustment, apply_adjustments, build_accounts, error_count, sample_adjustments,
};

#[test]
fn sample_reconciliation_has_no_errors() {
    let mut accounts = build_accounts(3_000);
    apply_adjustments(&mut accounts, &sample_adjustments());
    assert_eq!(error_count(&accounts), 0);
    // svc-1847 starts at 1000 + (1847 % 50) * 10 = 1470; +600 - 1800 = 270.
    assert_eq!(accounts.get("svc-1847"), Some(&Ok(270)));
}

#[test]
fn real_overdraft_is_still_recorded() {
    let mut accounts = build_accounts(10);
    let adjs = vec![
        Adjustment { account: "svc-0001".to_string(), delta: -2_000 },
        Adjustment { account: "svc-0001".to_string(), delta: 500 },
    ];
    apply_adjustments(&mut accounts, &adjs);
    assert_eq!(error_count(&accounts), 1);
    assert_eq!(accounts.get("svc-0001"), Some(&Err("overdrawn".to_string())));
}
