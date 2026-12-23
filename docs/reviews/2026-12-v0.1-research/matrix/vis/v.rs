#![debugger_visualizer(natvis_file = "v.natvis")]
#![debugger_visualizer(gdb_script_file = "v.py")]
pub struct Pt { pub x: i32, pub y: i32 }
fn main(){ let p = Pt{x:1,y:2}; println!("{}", p.x+p.y); }
