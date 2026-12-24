//! Shell completions and the manual page, both made from the arguments.

use clap::CommandFactory;
use clap_complete::Shell;
use silkprint::cli::Cli;

const NAME: &str = "silkprint";

/// Completions for `silkprint` and for its short name.
///
/// clap writes them for one name. Each shell has a way to use them for another,
/// except that `sp` already means something else in `PowerShell`.
pub fn script(shell: Shell) -> String {
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut Cli::command(), NAME, &mut script);
    let mut script = String::from_utf8_lossy(&script).into_owned();
    match shell {
        Shell::Bash => {
            script = script
                .lines()
                .map(|line| match line.trim_start() {
                    register if register.starts_with("complete -F") => format!("{line} sp\n"),
                    _ => format!("{line}\n"),
                })
                .collect();
        }
        Shell::Fish => script.push_str("complete -c sp --wraps silkprint\n"),
        Shell::Zsh => {
            script = script
                .replace("#compdef silkprint", "#compdef silkprint sp")
                .replace(
                    "compdef _silkprint silkprint",
                    "compdef _silkprint silkprint sp",
                );
        }
        _ => {}
    }
    script
}

/// The manual page, in roff.
pub fn man_page() -> std::io::Result<String> {
    let mut page = Vec::new();
    clap_mangen::Man::new(Cli::command()).render(&mut page)?;
    Ok(String::from_utf8_lossy(&page).into_owned())
}
