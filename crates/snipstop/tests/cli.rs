use std::process::Command;

fn run(flag: &str) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_snipstop"))
        .arg(flag)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn version_matches_package() {
    assert_eq!(
        run("--version").trim_end(),
        concat!("snipstop ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_lists_builtin_options() {
    let help = run("--help");
    assert!(help.contains("Usage: snipstop"));
    assert!(help.contains("--help"));
    assert!(help.contains("--version"));
}
