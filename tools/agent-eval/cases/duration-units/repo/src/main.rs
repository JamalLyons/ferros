use duration_units::parse_duration;

fn main() {
    for arg in std::env::args().skip(1) {
        match parse_duration(&arg) {
            Ok(secs) => println!("{arg} = {secs}s"),
            Err(e) => println!("{arg}: {e}"),
        }
    }
}
