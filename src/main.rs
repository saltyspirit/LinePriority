use std::collections::BTreeMap;
use std::io::{self, Write};
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use linepriority::{Http, Linear, TiePreference};

const USAGE: &str = "Usage:
  linepriority install-skill [--dir SKILLS_DIRECTORY]
  linepriority plan PROJECT_UUID [--lock IDENTIFIER]...
  linepriority apply PROJECT_UUID DIGEST [--lock IDENTIFIER]...
  linepriority workspace [--lock IDENTIFIER]... [--prefer-priority PROJECT_UUID]... [--prefer-manual PROJECT_UUID]... [--sequence IDENTIFIER,IDENTIFIER,...]...
  linepriority workspace apply DIGEST [--lock IDENTIFIER]... [--prefer-priority PROJECT_UUID]... [--prefer-manual PROJECT_UUID]... [--sequence IDENTIFIER,IDENTIFIER,...]...";

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("linepriority: {error:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1).map(|arg| {
        arg.into_string()
            .map_err(|_| anyhow::anyhow!("arguments must be UTF-8"))
    });
    let command = args.next().transpose()?.context(USAGE)?;
    if command == "install-skill" {
        return install_skill(&args.collect::<Result<Vec<_>>>()?);
    }
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    ensure!(
        matches!(command.as_str(), "plan" | "apply" | "workspace"),
        "{USAGE}"
    );

    let mut positional = Vec::new();
    let mut locks = Vec::new();
    let mut preferences = BTreeMap::new();
    let mut sequences = Vec::new();
    while let Some(arg) = args.next().transpose()? {
        match arg.as_str() {
            "--lock" => {
                let lock = args
                    .next()
                    .transpose()?
                    .context("--lock requires IDENTIFIER")?;
                ensure!(
                    !lock.is_empty() && !lock.starts_with('-'),
                    "--lock requires IDENTIFIER"
                );
                locks.push(lock);
            }
            "--prefer-priority" | "--prefer-manual" if command == "workspace" => {
                let value = args
                    .next()
                    .transpose()?
                    .with_context(|| format!("{arg} requires PROJECT_UUID"))?;
                let project = project_uuid(&value)?;
                let preference = if arg == "--prefer-priority" {
                    TiePreference::Priority
                } else {
                    TiePreference::Manual
                };
                let previous = preferences.insert(project.clone(), preference);
                ensure!(
                    previous.is_none_or(|previous| previous == preference),
                    "conflicting order preferences for project {project}"
                );
            }
            "--sequence" if command == "workspace" => {
                let value = args
                    .next()
                    .transpose()?
                    .context("--sequence requires a comma-separated issue list")?;
                ensure!(
                    !value.is_empty() && !value.starts_with('-'),
                    "--sequence requires a comma-separated issue list"
                );
                sequences.push(value);
            }
            _ if arg.starts_with('-') => bail!("unknown option {arg}\n{USAGE}"),
            _ => positional.push(arg),
        }
    }

    let (project, digest) = if command == "workspace" {
        let digest = match positional.as_slice() {
            [] => None,
            [apply] if apply == "apply" => bail!("workspace apply requires DIGEST"),
            [apply, digest] if apply == "apply" => Some(plan_digest(digest)?),
            _ => bail!("{USAGE}"),
        };
        (None, digest)
    } else {
        let project = project_uuid(positional.first().context("missing PROJECT_UUID")?)?;
        let digest = if command == "apply" {
            Some(plan_digest(
                positional.get(1).context("apply requires DIGEST")?,
            )?)
        } else {
            None
        };
        ensure!(
            positional.len() == 1 + usize::from(digest.is_some()),
            "{USAGE}"
        );
        (Some(project), digest)
    };

    let mut http = Http::from_env()?;
    let mut linear = Linear::new(&mut http);
    let mut stdout = io::stdout().lock();
    match (project, digest) {
        (Some(project), Some(digest)) => {
            serde_json::to_writer_pretty(&mut stdout, &linear.apply(&project, &digest, &locks)?)?;
        }
        (Some(project), None) => {
            serde_json::to_writer_pretty(&mut stdout, &linear.plan(&project, &locks)?)?;
        }
        (None, Some(digest)) => {
            serde_json::to_writer_pretty(
                &mut stdout,
                &linear.workspace_apply_with_sequences(
                    &digest,
                    &locks,
                    &preferences,
                    &sequences,
                )?,
            )?;
        }
        (None, None) => {
            serde_json::to_writer_pretty(
                &mut stdout,
                &linear.workspace_plan_with_sequences(&locks, &preferences, &sequences)?,
            )?;
        }
    }
    writeln!(stdout)?;
    Ok(())
}

fn install_skill(args: &[String]) -> Result<()> {
    use std::path::PathBuf;
    const SKILL: &[u8] = include_bytes!("../skills/linepriority/SKILL.md");
    let root = match args {
        [] => {
            let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            let home = PathBuf::from(std::env::var_os(variable).context("missing home directory")?);
            ensure!(home.is_absolute(), "{variable} must be an absolute path");
            home.join(".agents/skills")
        }
        [flag, path] if flag == "--dir" && !path.is_empty() && !path.starts_with('-') => {
            PathBuf::from(path)
        }
        _ => bail!("{USAGE}"),
    };
    let dir = root.join("linepriority");
    std::fs::create_dir_all(&dir)?;
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "refusing linked skill directory: {}",
        dir.display()
    );
    let path = dir.join("SKILL.md");
    match std::fs::File::create_new(&path) {
        Ok(mut file) => file.write_all(SKILL)?,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_file()
                    && meta.len() == SKILL.len() as u64
                    && std::fs::read(&path)? == SKILL,
                "{} already exists. Review it before replacing it.",
                path.display()
            );
            println!("Already installed: {}", path.display());
            return Ok(());
        }
        Err(err) => return Err(err).with_context(|| format!("cannot create {}", path.display())),
    }
    println!("Installed {}", path.display());
    Ok(())
}

fn project_uuid(project: &str) -> Result<String> {
    ensure!(
        project.len() == 36
            && project.bytes().enumerate().all(|(index, byte)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    byte == b'-'
                } else {
                    byte.is_ascii_hexdigit()
                }
            }),
        "PROJECT_UUID must be a hyphenated UUID"
    );
    Ok(project.to_ascii_lowercase())
}

fn plan_digest(digest: &str) -> Result<String> {
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "DIGEST must be a SHA-256 hex string"
    );
    Ok(digest.to_ascii_lowercase())
}
