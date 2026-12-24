//! Names of the standard library that need no word in the workspace, or few.

/// What every file can name without an import, other than traits and macros.
pub const PRELUDE: &[&str] = &[
    "Option",
    "Some",
    "None",
    "Result",
    "Ok",
    "Err",
    "Box",
    "String",
    "Vec",
    "drop",
    "size_of",
    "size_of_val",
    "align_of",
    "align_of_val",
];

/// Methods that types have from traits of the standard library without the workspace saying so.
pub const COMMON_METHODS: &[&str] = &[
    "to_string",
    "to_owned",
    "into",
    "try_into",
    "clone",
    "eq",
    "ne",
    "cmp",
    "partial_cmp",
    "max",
    "min",
    "as_ref",
    "as_mut",
    "borrow",
    "hash",
    "type_id",
    "fmt",
];

/// The methods of the traits that are usually imported only for them.
pub const TRAIT_METHODS: &[(&str, &[&str])] = &[
    ("fmt::Write", &["write_str", "write_char", "write_fmt"]),
    (
        "io::Write",
        &["write", "flush", "write_all", "write_fmt", "write_vectored", "by_ref"],
    ),
    (
        "io::Read",
        &[
            "read",
            "read_exact",
            "read_to_end",
            "read_to_string",
            "read_vectored",
            "bytes",
            "chain",
            "take",
            "by_ref",
        ],
    ),
    (
        "io::BufRead",
        &[
            "fill_buf",
            "consume",
            "read_until",
            "read_line",
            "lines",
            "split",
            "skip_until",
        ],
    ),
    ("io::Seek", &["seek", "rewind", "stream_position", "seek_relative"]),
    ("io::IsTerminal", &["is_terminal"]),
    ("str::FromStr", &["from_str"]),
    ("error::Error", &["source", "description", "cause"]),
    ("hash::Hash", &["hash", "hash_slice"]),
    (
        "hash::Hasher",
        &["finish", "write", "write_u8", "write_u32", "write_u64", "write_usize"],
    ),
    ("hash::BuildHasher", &["build_hasher", "hash_one"]),
    ("borrow::Borrow", &["borrow"]),
    ("fd::AsRawFd", &["as_raw_fd"]),
    ("fd::FromRawFd", &["from_raw_fd"]),
    ("fd::IntoRawFd", &["into_raw_fd"]),
    ("fd::AsFd", &["as_fd"]),
    ("ffi::OsStrExt", &["as_bytes", "from_bytes"]),
    ("ffi::OsStringExt", &["into_vec", "from_vec"]),
    (
        "process::CommandExt",
        &["exec", "pre_exec", "process_group", "uid", "gid", "arg0", "groups"],
    ),
    (
        "process::ExitStatusExt",
        &["signal", "core_dumped", "from_raw", "stopped_signal", "continued", "into_raw"],
    ),
    ("fs::PermissionsExt", &["mode", "set_mode", "from_mode"]),
    ("fs::OpenOptionsExt", &["mode", "custom_flags"]),
];
