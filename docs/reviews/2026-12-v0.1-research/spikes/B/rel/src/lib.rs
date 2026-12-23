use std::sync::Mutex;
pub static COUNTER: Mutex<u64> = Mutex::new(100);
#[derive(Debug, Clone, PartialEq)]
pub struct LibPoint { pub x: i32, pub y: i32, secret: u8 }
impl LibPoint {
    pub fn new(x: i32, y: i32) -> Self { Self { x, y, secret: 7 } }
    #[inline(never)]
    pub fn norm1(&self) -> i32 { self.x.abs() + self.y.abs() }
    #[inline(never)]
    fn private_secret(&self) -> u8 { self.secret }
    pub fn touch(&self) -> u8 { self.private_secret() }
}
#[inline(never)]
pub fn bump() -> u64 { let mut g = COUNTER.lock().unwrap(); *g += 1; *g }
