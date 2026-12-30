//! Questions to whoever runs a command.

use std::io::{BufRead, IsTerminal, Write};
use std::process::{Command, Stdio};

use anyhow::{Context, ensure};

pub fn is_interactive() -> bool {
    std::io::stdin().is_terminal()
}

pub fn line() -> anyhow::Result<String> {
    let mut line = String::new();
    ensure!(std::io::stdin().lock().read_line(&mut line).context("reading the answer")? > 0, "no answer was given");
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// An empty answer means the default.
pub fn ask(question: &str, default: &str) -> anyhow::Result<String> {
    print!("{question} [{default}]: ");
    std::io::stdout().flush()?;
    let answer = line()?;
    Ok(if answer.trim().is_empty() { default.into() } else { answer.trim().into() })
}

/// Does not show what is typed. Can be piped in as well.
pub fn secret(question: &str) -> anyhow::Result<String> {
    print!("{question}: ");
    std::io::stdout().flush()?;
    if !is_interactive() {
        return line();
    }
    // Hiding input takes system calls that safe Rust does not have, but the shells do.
    let mut shell = if cfg!(windows) {
        let mut shell = Command::new("powershell");
        shell.args(["-NoProfile", "-Command"]).arg(
            "[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false; $s = Read-Host -AsSecureString; \
             [Console]::Out.Write((New-Object Net.NetworkCredential('', $s)).Password)",
        );
        shell
    } else {
        let mut shell = Command::new("sh");
        shell.arg("-c").arg(
            "trap 'stty echo' EXIT; trap 'exit 130' INT TERM; stty -echo; \
             IFS= read -r line && printf %s \"$line\"",
        );
        shell
    };
    let output = shell.stdin(Stdio::inherit()).stderr(Stdio::inherit()).output().context("asking for a password")?;
    if !cfg!(windows) {
        println!();
    }
    ensure!(output.status.success(), "no password was given");
    String::from_utf8(output.stdout).context("the password is not valid text")
}
