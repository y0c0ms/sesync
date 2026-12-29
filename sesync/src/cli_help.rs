//! The words `sesync` prints about itself: the overview of its commands, the usage of a mistake, and `--help`.

/// `sesync --help`: every command, one line each. A command group names the command that lists its own.
pub const OVERVIEW: &str = "sesync keeps one conversation in step across coding agent harnesses

Usage: sesync <command>

Sessions
  --tui        browse sessions, choose where each one is mirrored
  view         sessions of this computer and paired machines in one window
  --status     list the sessions sesync keeps, with their copies
  --once       run one sync pass and stop
  --watch      keep syncing (what the installed service runs)
  mirrors      list copies that can be removed; --apply removes them

Other machines and people
  bridge       let a phone or another machine reach this one
  machine      use the sessions of another machine
  team         share sessions with a team
  herdr        check that herdr still does what sesync needs

`sesync <command> --help` says what view, bridge, machine, team and herdr take.";

/// Whether these arguments ask for help: a help word alone, or first in a command group.
pub fn asked(args: &[String]) -> bool {
    matches!(args.first().map(String::as_str), Some("--help" | "-h" | "help"))
}

/// What a usage mistake prints: what is wrong, then where to look. The whole argument list would push the first line,
/// the one that says what is wrong, off a small screen.
pub fn mistake(command: &str, message: &str) -> String {
    format!("{command}: {message}\nRun `{command} --help` for what it takes.")
}

/// The words of a state column for a person: the bridge says `waiting` for an agent that is idle at its prompt and
/// `blocked` for one that asks something, which read the other way round.
pub fn agent_state(bridge_state: &str) -> &str {
    match bridge_state {
        "waiting" => "idle",
        "blocked" => "needs you",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_is_asked_for_by_word_or_flag_and_only_first() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for word in ["--help", "-h", "help"] {
            assert!(asked(&args(&[word])));
        }
        assert!(!asked(&args(&[])));
        assert!(!asked(&args(&["prompt", "laptop", "help"])), "a prompt may hold the word");
    }

    #[test]
    fn a_mistake_names_what_is_wrong_first_and_the_help_command_second() {
        let text = mistake("sesync machine", "no machine named \"laptop\"");
        assert_eq!(text.lines().next(), Some("sesync machine: no machine named \"laptop\""));
        assert!(text.lines().nth(1).unwrap().contains("sesync machine --help"));
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn the_overview_fits_an_80_column_terminal_and_names_every_command() {
        assert!(OVERVIEW.lines().all(|l| l.chars().count() <= 80), "{OVERVIEW}");
        for command in ["--tui", "view", "--status", "--once", "--watch", "mirrors", "bridge", "machine", "team", "herdr"] {
            assert!(OVERVIEW.contains(&format!("\n  {command} ")), "{command}");
        }
    }

    #[test]
    fn an_idle_agent_and_one_that_asks_read_apart() {
        assert_eq!(agent_state("waiting"), "idle");
        assert_eq!(agent_state("blocked"), "needs you");
        assert_eq!(agent_state("working"), "working");
        assert_eq!(agent_state("closed"), "closed");
    }
}
