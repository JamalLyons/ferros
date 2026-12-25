//! The environment that keeps a `ferros` a test starts away from the developer's own files.
//! [`transcript`](crate::transcript) re-exports it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::{harness, scratch};

/// An empty directory for `XDG_CONFIG_HOME`, so no `ferros` a test starts reads the
/// developer's own `~/.config/ferros/config.toml`. A test that wants a config file points
/// `XDG_CONFIG_HOME` at a scratch directory of its own instead.
///
/// # Panics
///
/// Panics when the directory cannot be created.
pub fn no_config_home() -> &'static Path
{
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join("ferros-tests-no-config");
        std::fs::create_dir_all(&dir).unwrap_or_else(|err| panic!("ferros-tests: cannot create {}: {err}", dir.display()));
        dir
    })
}

/// The directory [`isolation`] gives the test on this thread, removed with the test's scratch
/// paths by the harness, or when the thread ends for a test that does not use it.
struct TestHome
{
    path: PathBuf,
    in_harness: bool,
}

impl Drop for TestHome
{
    fn drop(&mut self)
    {
        if !self.in_harness {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

thread_local! {
    static TEST_HOME: TestHome = {
        let path = scratch::create_dir("ferros-test-home");
        let in_harness = harness::register_scratch_if_active(path.clone());
        TestHome { path, in_harness }
    };
}

/// The environment that keeps a `ferros` a test starts out of the developer's home: no config
/// file ([`no_config_home`]), and the debug-info cache and the log in a directory of the
/// test's own. [`ferros_command`](crate::transcript::ferros_command) sets it; a test that starts `ferros` another way does so
/// itself.
#[must_use]
pub fn isolation() -> Vec<(&'static str, PathBuf)>
{
    let home = TEST_HOME.with(|home| home.path.clone());
    vec![
        ("XDG_CONFIG_HOME", no_config_home().to_path_buf()),
        ("XDG_CACHE_HOME", home.join("cache")),
        ("FERROS_LOG_FILE", home.join("ferros.log")),
    ]
}
