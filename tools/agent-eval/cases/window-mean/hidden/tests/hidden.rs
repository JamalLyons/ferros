use latency_window::Window;

#[test]
fn partial_window() {
    let mut w = Window::new(4);
    for s in [10.0, 20.0, 30.0] {
        w.push(s);
    }
    assert_eq!(w.samples(), vec![10.0, 20.0, 30.0]);
    assert_eq!(w.mean(), Some(20.0));
}

#[test]
fn wrapped_window_keeps_newest() {
    let mut w = Window::new(3);
    for s in 1..=7 {
        w.push(f64::from(s));
    }
    assert_eq!(w.samples(), vec![5.0, 6.0, 7.0]);
    assert_eq!(w.mean(), Some(6.0));
}

#[test]
fn empty_window() {
    assert_eq!(Window::new(2).mean(), None);
}
