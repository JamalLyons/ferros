use latency_window::Window;

fn main() {
    let mut window = Window::new(4);
    for arg in std::env::args().skip(1) {
        let sample: f64 = arg.parse().expect("each argument is a number of milliseconds");
        window.push(sample);
    }
    match window.mean() {
        Some(mean) => println!("mean of last {} samples: {mean:.2} ms", window.samples().len()),
        None => println!("no samples"),
    }
}
