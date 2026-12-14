use std::io::{self, Write};
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use linepriority::{Http, Linear};

const USAGE: &str = "Usage:
  linepriority plan PROJECT_UUID [--lock IDENTIFIER]...
  linepriority apply PROJECT_UUID DIGEST [--lock IDENTIFIER]...";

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
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    ensure!(command == "plan" || command == "apply", "{USAGE}");

    let mut positional = Vec::new();
    let mut locks = Vec::new();
    while let Some(arg) = args.next().transpose()? {
        if arg == "--lock" {
            let lock = args
                .next()
                .transpose()?
                .context("--lock requires IDENTIFIER")?;
            ensure!(
                !lock.is_empty() && !lock.starts_with('-'),
                "--lock requires IDENTIFIER"
            );
            locks.push(lock);
        } else if arg.starts_with('-') {
            bail!("unknown option {arg}\n{USAGE}");
        } else {
            positional.push(arg);
        }
    }

    let project = positional.first().context("missing PROJECT_UUID")?;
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
    let project = project.to_ascii_lowercase();
    let digest = if command == "apply" {
        let digest = positional.get(1).context("apply requires DIGEST")?;
        ensure!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "DIGEST must be a SHA-256 hex string"
        );
        Some(digest.to_ascii_lowercase())
    } else {
        None
    };
    ensure!(
        positional.len() == 1 + usize::from(digest.is_some()),
        "{USAGE}"
    );

    let mut http = Http::from_env()?;
    let mut linear = Linear::new(&mut http);
    let mut stdout = io::stdout().lock();
    if let Some(digest) = digest {
        serde_json::to_writer_pretty(&mut stdout, &linear.apply(&project, &digest, &locks)?)?;
    } else {
        serde_json::to_writer_pretty(&mut stdout, &linear.plan(&project, &locks)?)?;
    }
    writeln!(stdout)?;
    Ok(())
}
