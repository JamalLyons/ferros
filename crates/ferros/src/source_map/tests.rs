use super::*;

/// The map cargo 1.101.0-beta.6 wrote for a package `trim` with a path dependency and a
/// registry one, its directories shortened.
const CARGO: &str = r#"{"v":1,"rust_version":"1.101.0-beta.6","workspace_root":"/w/trim","remaps":[{"from":".","to":"/w/trim"},{"from":"/cargo/build-dir","to":"/w/trim/target"},{"from":"/cargo/deps/dep-0.1.0","to":"/w/dep"},{"from":"/cargo/registry/25cdd57fae9f0462","to":"/h/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f"},{"from":"/rustc/6e31388c6c7cbb58ebaff166c1f1b45d3fce77e4","to":"/h/.rustup/toolchains/beta/lib/rustlib/src/rust"}]}"#;

fn pair(from: &str, to: &str) -> SourcePrefix
{
    prefix(from, Path::new(to)).expect("UTF-8")
}

/// A new directory with a program `app` in it, removed on drop.
struct Dir(PathBuf);

impl Dir
{
    fn new(name: &str) -> Self
    {
        let path = std::env::temp_dir().join(format!("ferros-source-map-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create a scratch directory");
        let dir = Self(path.canonicalize().expect("resolve it"));
        std::fs::write(dir.app(), "").expect("write the program");
        dir
    }

    fn app(&self) -> PathBuf
    {
        self.0.join("app")
    }

    fn map(&self) -> PathBuf
    {
        self.0.join("app.trim-paths.json")
    }
}

impl Drop for Dir
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cargos_map_is_read()
{
    let expected = SourceMap::new(vec![
        pair(".", "/w/trim"),
        pair("/cargo/build-dir", "/w/trim/target"),
        pair("/cargo/deps/dep-0.1.0", "/w/dep"),
        pair(
            "/cargo/registry/25cdd57fae9f0462",
            "/h/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f",
        ),
        pair(
            "/rustc/6e31388c6c7cbb58ebaff166c1f1b45d3fce77e4",
            "/h/.rustup/toolchains/beta/lib/rustlib/src/rust",
        ),
    ]);
    assert_eq!(parse(CARGO.as_bytes()), Ok(expected));
}

#[test]
fn a_record_that_leads_nowhere_is_left_out()
{
    let text = r#"{"v":1,"new":[],"remaps":[7,{"from":"."},{"from":"","to":"/a"},{"from":"a","to":"b"},{"from":"c","to":"/c","new":1}]}"#;
    assert_eq!(parse(text.as_bytes()), Ok(SourceMap::new([pair("c", "/c")])));
}

#[test]
fn a_file_that_cannot_be_used_is_a_reason_not_an_error()
{
    let dir = Dir::new("unusable");
    let maps = SourceMaps::default();
    let problem = |text: &[u8]| {
        std::fs::write(dir.map(), text).expect("write the map");
        let map = maps.of_image(&dir.app());
        assert!(map.is_empty());
        let problem = map.problem.expect("a reason");
        let start = format!("cannot use {}: ", dir.map().display());
        problem.strip_prefix(&start).unwrap_or_else(|| panic!("{problem}")).to_owned()
    };
    assert!(problem(b"").starts_with("it is not JSON: "));
    assert!(problem(b"{\"v\":1,\"rema").starts_with("it is not JSON: "));
    assert!(problem(b"\xff\xfe").starts_with("it is not JSON: "));
    assert_eq!(problem(b"[]"), "it has no format version");
    assert_eq!(
        problem(b"{\"v\":2,\"remaps\":[]}"),
        "its format version is 2, and this ferros reads 1"
    );
    assert_eq!(problem(b"{\"v\":1,\"remaps\":{}}"), "it has no list of remaps");

    std::fs::remove_file(dir.map()).expect("remove the map");
    let absent = format!(
        "there is no {}, Cargo's map of the directories it removed",
        dir.map().display()
    );
    assert_eq!(maps.of_image(&dir.app()).problem, Some(absent));
    std::fs::create_dir(dir.map()).expect("a directory of that name");
    let problem = maps.of_image(&dir.app()).problem.expect("a reason");
    assert!(problem.ends_with(": it is not a file"), "{problem}");
}

#[test]
fn the_flag_goes_over_cargos_map_and_that_over_the_config()
{
    let dir = Dir::new("order");
    std::fs::write(dir.map(), r#"{"v":1,"remaps":[{"from":".","to":"/cargo-says"}]}"#).expect("write the map");
    let (flag, cargo, config) = (
        SourceMap::new([pair(".", "/flag-says")]),
        SourceMap::new([pair(".", "/cargo-says")]),
        SourceMap::new([pair(".", "/config-says")]),
    );
    let maps = SourceMaps {
        flag: flag.clone(),
        config: config.clone(),
        resigned: Some((PathBuf::from("/copies/app"), dir.app())),
    };
    let all = flag.or(cargo).or(config);
    assert_eq!(maps.of_image(&dir.app()), all);
    // The map of a `--resign` copy is beside the program it was made from.
    assert_eq!(maps.of_image(Path::new("/copies/app")), all);
}

/// The loader lists a copy made under `/tmp` as `/private/tmp/...`.
#[test]
#[cfg(unix)]
fn a_resigned_copy_is_known_by_another_path_too()
{
    let dir = Dir::new("resigned");
    std::fs::write(dir.map(), r#"{"v":1,"remaps":[{"from":".","to":"/w"}]}"#).expect("write the map");
    let copies = dir.0.join("copies");
    std::fs::create_dir(&copies).expect("create a directory for the copy");
    std::fs::write(copies.join("app"), "").expect("write the copy");
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(&copies, &link).expect("link");
    let maps = SourceMaps {
        resigned: Some((link.join("app"), dir.app())),
        ..SourceMaps::default()
    };
    assert_eq!(maps.of_image(&copies.join("app")), SourceMap::new([pair(".", "/w")]));
}

#[test]
#[cfg(unix)]
fn the_map_of_a_symbolic_link_is_beside_the_program()
{
    let dir = Dir::new("link");
    std::fs::write(dir.map(), r#"{"v":1,"remaps":[{"from":".","to":"/w"}]}"#).expect("write the map");
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(dir.app(), &link).expect("link");
    assert_eq!(SourceMaps::default().of_image(&link), SourceMap::new([pair(".", "/w")]));
}

#[test]
fn the_flag_takes_a_prefix_and_a_directory()
{
    assert_eq!(parse_prefix(".=/w/a=b"), Ok(pair(".", "/w/a=b")));
    let here = std::env::current_dir().expect("a current directory").join("sub");
    assert_eq!(
        parse_prefix("/build=sub").map(|prefix| prefix.to),
        Ok(here.to_str().expect("UTF-8").to_owned())
    );
    if let Some(home) = crate::config::home_from_env() {
        let work = home.join("work");
        assert_eq!(parse_prefix(".=~/work"), Ok(pair(".", work.to_str().expect("UTF-8"))));
    }
    for wrong in ["/w", "=/w", ".="] {
        let error = parse_prefix(wrong).expect_err(wrong);
        assert!(error.starts_with("expected FROM=DIR"), "{error}");
    }
}
