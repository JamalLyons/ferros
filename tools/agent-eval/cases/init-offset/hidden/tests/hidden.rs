use init_offset::{Calibration, calibrate_series, default_calibration, sample_readings};

#[test]
fn sample_readings_calibrate_from_zero_point() {
    let calibrated = calibrate_series(default_calibration(), &sample_readings());
    assert_eq!(calibrated, vec![0, 30, 60, 90, 120]);
}

#[test]
fn negative_zero_point_shifts_upward() {
    let cal = Calibration { scale_num: 2, scale_den: 1, zero_point_mv: -15 };
    assert_eq!(calibrate_series(cal, &[-15, 0, 10]), vec![0, 30, 50]);
}
