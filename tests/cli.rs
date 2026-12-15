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

#[test]
fn workspace_apply_requires_a_digest_before_opening_a_connection() {
    let output = Command::new(env!("CARGO_BIN_EXE_linepriority"))
        .args([
            "workspace",
            "apply",
            "--sequence",
            "ENG-2,ENG-1",
            "--sequence",
            "ENG-4,ENG-3",
            "--prefer-priority",
            "11111111-1111-1111-1111-111111111111",
            "--prefer-priority",
            "22222222-2222-2222-2222-222222222222",
            "--prefer-manual",
            "33333333-3333-3333-3333-333333333333",
        ])
        .env_remove("LINEAR_API_KEY")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("workspace apply requires DIGEST"));
    assert!(output.stdout.is_empty());
}

#[test]
fn sequence_is_workspace_only() {
    let output = Command::new(env!("CARGO_BIN_EXE_linepriority"))
        .args([
            "plan",
            "22222222-2222-2222-2222-222222222222",
            "--sequence",
            "ENG-2,ENG-1",
        ])
        .env_remove("LINEAR_API_KEY")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown option --sequence"));
}
