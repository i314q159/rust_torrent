use super::*;

#[test]
fn info_hash_hex_roundtrip() {
    let hex = "0123456789abcdef0123456789abcdef01234567";
    let hash = InfoHash::from_hex(hex).unwrap();
    assert_eq!(hash.to_hex(), hex);
    assert_eq!(hash.to_string(), hex);
    assert_eq!(
        InfoHash::from_hex("0123456789ABCDEF0123456789ABCDEF01234567").unwrap(),
        hash
    );
}

#[test]
fn info_hash_rejects_bad_hex() {
    assert!(InfoHash::from_hex("deadbeef").is_none());
    assert!(InfoHash::from_hex("0123456789abcdef0123456789abcdef0123456g").is_none());
    assert!(InfoHash::from_hex("0123456789abcdef0123456789abcdef0123456").is_none());
}

#[test]
fn accepts_normal_path_components() {
    for name in ["movie.mp4", "Season 1", "中文名.txt", "a.b.c", ".gitignore"] {
        assert!(
            validate_path_component(name).is_ok(),
            "{name:?} should be accepted"
        );
    }
}

#[test]
fn rejects_dangerous_path_components() {
    for name in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "C:",
        "bad:name",
        "bad?name",
        "bad*name",
        "ctrl\u{0007}",
        "trailing.",
        "trailing ",
        "CON",
        "con.txt",
        "NUL.tar.gz",
        "COM1",
        "LPT9.bin",
        "x<y",
    ] {
        assert!(
            validate_path_component(name).is_err(),
            "{name:?} should be rejected"
        );
    }
}
