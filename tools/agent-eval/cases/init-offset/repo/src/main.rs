use init_offset::{calibrate_series, default_calibration, sample_readings};

fn main() {
    let calibrated = calibrate_series(default_calibration(), &sample_readings());
    println!("calibrated: {calibrated:?}");
}
