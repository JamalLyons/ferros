use duration_units::parse_duration;

#[test]
fn single_units() {
    assert_eq!(parse_duration("90s"), Ok(90));
    assert_eq!(parse_duration("15m"), Ok(900));
    assert_eq!(parse_duration("2h"), Ok(7200));
    assert_eq!(parse_duration("45"), Ok(45));
}

#[test]
fn combined_units() {
    assert_eq!(parse_duration("1h30m"), Ok(5400));
    assert_eq!(parse_duration("1h1s"), Ok(3601));
    assert_eq!(parse_duration("2h0m5s"), Ok(7205));
    assert_eq!(parse_duration("1h5"), Ok(3605));
}

#[test]
fn errors() {
    assert!(parse_duration("").is_err());
    assert!(parse_duration("h").is_err());
    assert!(parse_duration("1x").is_err());
}
