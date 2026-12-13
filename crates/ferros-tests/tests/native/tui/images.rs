//! Real-process pty tests for pane 0 (Images): a library `dlopen` loads appears at the next
//! stop marked new and with debug information (`docs/design/tui.md`, section 2).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

#[test]
fn images_lists_a_dlopened_library_after_it_loads()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let line = fixture.marker_line_in("dlopen_lib/lib.rs", "in_loaded");
        let mut tui = TuiScreen::launch(&tag, &fixture);
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        // At entry the main executable is listed with debug information, the library not.
        tui.send_keys(b"0");
        tui.wait_for(r"\[0 Images\]", TIMEOUT);
        tui.wait_for(r"  dbg 0x[0-9a-f]{12,} \S*dlopen_lib\b", TIMEOUT);
        tui.wait_for(r" images · 1 dbg ", TIMEOUT);
        assert!(
            tui.find("libdlopen_lib.dylib").is_none(),
            "the library is listed before dlopen\n{}",
            tui.dump()
        );

        tui.send_keys(format!(":break dlopen_lib/lib.rs:{line}\r").as_bytes());
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        // The library is listed last, marked new (a glyph, not only color), with debug info.
        // The system libraries the loader mapped after entry are new at this stop too.
        tui.send_keys(b"G");
        tui.wait_for(r"• dbg 0x[0-9a-f]{12,} \S*libdlopen_lib\.dylib", TIMEOUT);
        tui.wait_for(r" images · 2 dbg ", TIMEOUT);

        // `U` shows UUIDs under each row.
        tui.send_keys(b"U");
        tui.wait_for(r" · uuid ", TIMEOUT);
        tui.wait_for(r"  [0-9a-f]{32}\b", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
