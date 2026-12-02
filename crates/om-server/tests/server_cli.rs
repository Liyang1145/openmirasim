use std::process::Command;

#[test]
fn command_line_queries_exit_before_server_initialization() {
    let dir = tempfile::tempdir().unwrap();
    let run = |flag: &str| {
        Command::new(env!("CARGO_BIN_EXE_om-server"))
            .arg(flag)
            .env_clear()
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("OM_DATA_DIR", dir.path().join("data"))
            // Even an invalid server configuration must allow help and version queries.
            .env("OM_BIND", "invalid")
            .output()
            .unwrap()
    };
    for flag in ["--help", "-h"] {
        let output = run(flag);
        assert!(output.status.success());
        let help = std::str::from_utf8(&output.stdout).unwrap();
        assert!(help.contains("Usage: om-server") && help.contains("OM_BIND"));
    }
    for flag in ["--version", "-V"] {
        let output = run(flag);
        assert!(output.status.success());
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap().trim(),
            concat!("om-server ", env!("CARGO_PKG_VERSION"))
        );
    }
    let unknown = run("--unknown");
    assert!(!unknown.status.success());
    assert!(
        std::str::from_utf8(&unknown.stderr)
            .unwrap()
            .contains("--help")
    );
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
