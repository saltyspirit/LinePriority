use std::{fs, path::PathBuf, process::Command};

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("linepriority {name} {}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_linepriority"));
        cmd.current_dir(&self.0)
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env_remove("LINEAR_API_KEY")
            .arg("install-skill");
        cmd
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn can_target_a_different_clients_skills_directory_without_touching_home_skills() {
    let home = Home::new("custom");
    let result = home
        .cli()
        .args(["--dir", "other agent/skills"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        home.0
            .join("other agent/skills/linepriority/SKILL.md")
            .is_file()
    );
    assert!(!home.0.join(".agents").exists());
    for args in [
        vec!["--dir"],
        vec!["--dir", ""],
        vec!["--dir", "--force"],
        vec!["--unexpected"],
    ] {
        assert!(!home.cli().args(args).output().unwrap().status.success());
    }
}

#[cfg(unix)]
#[test]
fn refuses_a_redirected_skill_directory() {
    let home = Home::new("symlink");
    let root = home.0.join(".agents/skills");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&home.0, root.join("linepriority")).unwrap();
    assert!(!home.cli().output().unwrap().status.success());
    assert!(!home.0.join("SKILL.md").exists());
}

#[test]
fn an_identical_install_is_a_no_op_and_local_edits_are_preserved() {
    let home = Home::new("repeat");
    assert!(home.cli().output().unwrap().status.success());
    assert!(home.cli().output().unwrap().status.success());
    let target = home.0.join(".agents/skills/linepriority/SKILL.md");
    fs::write(&target, "custom instructions").unwrap();
    let refused = home.cli().output().unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("already exists"));
    assert_eq!(fs::read_to_string(target).unwrap(), "custom instructions");
}

#[test]
fn installs_the_bundled_skill_offline_in_the_shared_user_directory() {
    let home = Home::new("shared");
    let result = home.cli().output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let target = home.0.join(".agents/skills/linepriority/SKILL.md");
    let text = fs::read_to_string(target).unwrap();
    assert!(text.starts_with("---\nname: linepriority\ndescription: "));
    assert!(text.contains("linepriority workspace"));
    assert_eq!(
        text,
        fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/skills/linepriority/SKILL.md"
        ))
        .unwrap()
    );
}
