use std::fmt::Debug;
use std::future::Future;
use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};
struct YieldOnce(bool);
impl Future for YieldOnce { type Output = u32; fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<u32> { if self.0 { Poll::Ready(7) } else { self.0 = true; Poll::Pending } } }
async fn work<T: Debug + Clone>(items: Vec<T>, tag: &str) -> usize {
    let got = YieldOnce(false).await;
    let total = items.len() + got as usize + tag.len(); // BREAK
    std::hint::black_box(&total);
    let again = YieldOnce(false).await;
    total + again as usize
}
fn main() {
    let mut f = pin!(async { work(vec![1.5f32, 2.5], "tag").await + work(vec!["a", "b", "c"], "zz").await });
    let mut cx = Context::from_waker(Waker::noop());
    loop { if let Poll::Ready(v) = f.as_mut().poll(&mut cx) { println!("done {v}"); break } }
}
