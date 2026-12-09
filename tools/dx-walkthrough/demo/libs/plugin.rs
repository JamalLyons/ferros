//! `libdx_plugin.dylib`: not linked. `dx-demo` loads it with `dlopen` partway through
//! `main`, so a breakpoint here is pending at launch and resolves when it loads.

/// `value * 3 + 1`, through a local so there is something to inspect.
#[unsafe(no_mangle)]
pub extern "C" fn dx_plugin_transform(value: u64) -> u64
{
    let tripled = value * 3; // BP-PLUGIN: breakpoint in a dlopen'ed library (pending, then resolved)
    tripled + 1
}
