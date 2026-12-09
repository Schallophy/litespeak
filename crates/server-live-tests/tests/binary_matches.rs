//! The live-tests binary is a copy of the shipped server binary.
//!
//! `persistence_live` restarts the real process and checks what survived the
//! exit, which needs `CARGO_BIN_EXE_litespeak-server` — and Cargo only sets that
//! for a binary declared by the crate under test. So this crate carries its own
//! copy. A copy that drifts would test a server nobody ships, which is worse
//! than no test at all, so the two files are compared here.

#[test]
fn the_test_binary_matches_the_shipped_one() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let shipped = here.join("../server/src/bin/litespeak-server.rs");
    let copy = here.join("src/bin/litespeak-server.rs");

    let read = |path: &std::path::Path| {
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
    };
    assert_eq!(
        read(&copy),
        read(&shipped),
        "src/bin/litespeak-server.rs has drifted from crates/server/src/bin/litespeak-server.rs; \
         copy the shipped file over it"
    );
}
