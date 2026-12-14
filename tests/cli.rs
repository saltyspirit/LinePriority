use std::process::Command;

#[test]
fn apply_requires_an_explicit_digest_before_opening_a_connection() {
    let output = Command::new(env!("CARGO_BIN_EXE_linepriority"))
        .args(["apply", "22222222-2222-2222-2222-222222222222"])
        .env_remove("LINEAR_API_KEY")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("apply requires DIGEST"));
    assert!(output.stdout.is_empty());
}
