use std::process::Command;

extern "C" {
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(code: i32) -> !;
}

fn hit_me(who: &str) -> i32 {
    println!("hit_me: {who}");
    42
}

fn main() {
    let out = Command::new("/bin/echo").arg("SPAWN_OK").status().unwrap();
    println!("spawn_status={}", out.code().unwrap_or(-1));

    // Also test raw fork() without exec() while a breakpoint is set on hit_me
    let pid = unsafe { fork() };
    if pid == 0 {
        // Child calls hit_me! If parent's software breakpoint BRK is still in child's memory,
        // child will die with SIGTRAP (signal 5)!
        let v = hit_me("child");
        unsafe { _exit(if v == 42 { 0 } else { 1 }) };
    } else {
        let mut status: i32 = 0;
        unsafe { waitpid(pid, &mut status, 0) };
        let exited = (status & 0x7f) == 0;
        let sig = status & 0x7f;
        println!("fork_child exited={exited} sig={sig} raw_status={status}");
        hit_me("parent");
    }
}
