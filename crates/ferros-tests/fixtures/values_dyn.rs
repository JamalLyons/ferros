//! Trait objects for the value formatter integration test.

use std::fmt::Debug;
use std::hint::black_box;
use std::rc::{Rc, Weak as RcWeak};
use std::sync::{Arc, Weak};

#[derive(Debug)]
struct Reading
{
    count: u32,
}

trait Shape
{
    fn area(&self) -> u32;
}

struct Rectangle
{
    width: u32,
    height: u32,
}

struct Square
{
    side: u32,
}

impl Shape for Rectangle
{
    fn area(&self) -> u32
    {
        self.width * self.height
    }
}

impl Shape for Square
{
    fn area(&self) -> u32
    {
        self.side * self.side
    }
}

/// Aligned past the two counts of a shared allocation, so the value starts at offset 64.
#[repr(align(64))]
struct Aligned
{
    side: u32,
}

impl Shape for Aligned
{
    fn area(&self) -> u32
    {
        self.side
    }
}

type Callback = dyn Fn() -> u32 + Send + Sync;

trait Button
{
    fn on_click(&self) -> Arc<Callback>;
}

impl Rectangle
{
    fn on_resize(&self) -> Box<Callback>
    {
        let width = self.width;
        Box::new(move || width)
    }
}

impl Button for Rectangle
{
    fn on_click(&self) -> Arc<Callback>
    {
        let height = self.height;
        Arc::new(move || height)
    }
}

fn constant<T: Copy + Into<u32> + Send + Sync + 'static>(value: T) -> Box<Callback>
{
    Box::new(move || value.into())
}

/// Closures of two functions with one name.
fn same_named_closures() -> (Box<Callback>, Box<Callback>)
{
    let same_int = {
        fn same(int: u32) -> Box<Callback>
        {
            Box::new(move || int)
        }
        same(41)
    };
    let same_float = {
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "2.5")]
        fn same(float: f32) -> Box<Callback>
        {
            Box::new(move || float as u32 + 1)
        }
        same(2.5)
    };
    (same_int, same_float)
}

/// Two structs with one name.
fn same_named_structs() -> (Arc<dyn Shape>, Arc<dyn Shape>)
{
    let twin_int: Arc<dyn Shape> = {
        struct Twin
        {
            int: u32,
        }
        impl Shape for Twin
        {
            fn area(&self) -> u32
            {
                self.int
            }
        }
        Arc::new(Twin { int: 42 })
    };
    let twin_float: Arc<dyn Shape> = {
        struct Twin
        {
            float: f32,
        }
        impl Shape for Twin
        {
            fn area(&self) -> u32
            {
                self.float.to_bits()
            }
        }
        Arc::new(Twin { float: 3.5 })
    };
    (twin_int, twin_float)
}

fn main()
{
    let reading = Reading { count: 11 };
    let debug: &dyn Debug = &reading;
    let rectangle: Box<dyn Shape> = Box::new(Rectangle { width: 3, height: 5 });
    let square: Box<dyn Shape> = Box::new(Square { side: 7 });

    let mut other = Square { side: 8 };
    let base = black_box(20_u32);
    let box_multi: Box<dyn Shape + Send> = Box::new(Square { side: 9 });
    let box_callback: Box<Callback> = Box::new(move || base);
    let box_once: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || base + 2);
    let box_plain: Box<Callback> = Box::new(|| 23);
    let method = Rectangle { width: 24, height: 25 }.on_resize();
    let trait_method = Rectangle { width: 26, height: 27 }.on_click();
    let generic_u8 = constant(28_u8);
    let generic_u16 = constant(29_u16);
    let (same_int, same_float) = same_named_closures();
    let (twin_int, twin_float) = same_named_structs();
    let mut calls = base;
    let box_mut: Box<dyn FnMut() -> u32 + Send> = Box::new(move || {
        calls += 1;
        calls
    });
    let arc_single: Arc<dyn Shape> = Arc::new(Square { side: 10 });
    let arc_multi: Arc<dyn Shape + Send + Sync> = Arc::new(Square { side: 11 });
    let arc_callback: Arc<Callback> = Arc::new(move || base + 1);
    let arc_aligned: Arc<dyn Shape> = Arc::new(Aligned { side: 12 });
    let rc_single: Rc<dyn Shape> = Rc::new(Rectangle { width: 13, height: 14 });
    let rc_clone = Rc::clone(&rc_single);
    let rc_weak: RcWeak<dyn Shape> = Rc::downgrade(&rc_single);
    let arc_weak: Weak<dyn Shape> = Arc::downgrade(&arc_single);
    let dangling: Weak<dyn Shape> = Weak::<Square>::new();
    let ref_multi: &(dyn Shape + Send) = &Square { side: 15 };
    let mut_multi: &mut (dyn Shape + Send) = &mut other;
    let ref_vec: &dyn Debug = &vec![1, 2];
    let box_vec: Box<dyn Debug> = Box::new(vec![3]);
    let rc_vec: Rc<dyn Debug> = Rc::new(vec![4, 5]);

    black_box((&debug, &rectangle, &square)); // BREAK: inspect
    black_box((&ref_vec, &box_vec, &rc_vec));
    black_box((&rc_clone, &rc_weak, &arc_weak, &dangling));
    black_box((reading.count, rectangle.area(), square.area()));
    black_box((box_multi.area(), box_callback(), arc_single.area(), arc_multi.area()));
    black_box((arc_callback(), arc_aligned.area(), rc_single.area(), ref_multi.area()));
    black_box((mut_multi.area(), box_once(), box_plain()));
    black_box((method(), trait_method(), generic_u8(), generic_u16()));
    black_box((same_int(), same_float(), twin_int.area(), twin_float.area()));
    let mut box_mut = box_mut;
    black_box(box_mut());
}
