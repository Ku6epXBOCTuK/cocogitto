#[cfg(any(windows, test))]
use std::collections::VecDeque;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::process::Command;

#[cfg(windows)]
use once_cell::sync::Lazy;

#[cfg(any(windows, test))]
struct Shebang {
    interpreter: String,
    args: Vec<String>,
}

#[cfg(any(windows, test))]
fn parse_shebang(first_line: &str) -> Option<Shebang> {
    let line = first_line.strip_prefix("#!")?.trim();
    let mut parts = line.split_whitespace();
    let interpreter = parts.next()?;
    let args = parts.map(str::to_owned).collect::<Vec<_>>();

    if interpreter_name(interpreter).eq_ignore_ascii_case("env") {
        return parse_env_shebang(args);
    }

    Some(Shebang {
        interpreter: interpreter.to_owned(),
        args,
    })
}

#[cfg(any(windows, test))]
fn parse_env_shebang(args: Vec<String>) -> Option<Shebang> {
    let mut args = VecDeque::from(args);
    let interpreter = loop {
        let arg = args.pop_front()?;
        if arg == "--" {
            break args.pop_front()?;
        }
        if let Some(value) = arg.strip_prefix("--split-string=") {
            for token in value.split_whitespace().rev() {
                args.push_front(token.to_owned());
            }
            continue;
        }
        if let Some(value) = arg.strip_prefix("-S").filter(|value| !value.is_empty()) {
            for token in value.split_whitespace().rev() {
                args.push_front(token.to_owned());
            }
            continue;
        }
        if matches!(
            arg.as_str(),
            "-S" | "--split-string"
                | "-i"
                | "--ignore-environment"
                | "-0"
                | "--null"
                | "-v"
                | "--debug"
        ) || arg.starts_with("--unset=")
            || arg.starts_with("--chdir=")
        {
            continue;
        }
        if matches!(arg.as_str(), "-u" | "--unset" | "-C" | "--chdir") {
            args.pop_front();
            continue;
        }
        if arg.starts_with("-u") || arg.starts_with("-C") {
            continue;
        }
        if is_env_assignment(&arg) {
            continue;
        }
        break arg;
    };

    Some(Shebang {
        interpreter,
        args: args.into_iter().collect(),
    })
}

#[cfg(any(windows, test))]
fn is_env_assignment(arg: &str) -> bool {
    let Some((name, _)) = arg.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    matches!(chars.next(), Some(first) if first == '_' || first.is_ascii_alphabetic())
        && chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
}

#[cfg(any(windows, test))]
fn interpreter_name(interpreter: &str) -> &str {
    interpreter
        .rsplit(['/', '\\'])
        .next()
        .expect("rsplit yields at least one item")
}

/// Build the command used to execute a git hook.
///
/// On Windows, hooks without a shebang and `sh` hooks run through Git's POSIX
/// shell and other shebang hooks run through the interpreter from the shebang.
/// On Unix, shebang hooks are executed directly.
#[cfg(windows)]
pub(crate) fn git_hook_command(hook_path: &Path, first_line: &str) -> Command {
    let Some(shebang) = parse_shebang(first_line) else {
        return shell_hook_command(hook_path, &[]);
    };

    if is_sh_interpreter(&shebang.interpreter) {
        return shell_hook_command(hook_path, &shebang.args);
    }

    let program = resolve_windows_interpreter(&shebang.interpreter)
        .unwrap_or_else(|| PathBuf::from(&shebang.interpreter));
    let mut command = Command::new(program);
    command.args(&shebang.args);
    command.arg(hook_path);
    command
}

#[cfg(not(windows))]
pub(crate) fn git_hook_command(hook_path: &Path, first_line: &str) -> Command {
    if first_line.starts_with("#!") {
        Command::new(hook_path)
    } else {
        let mut command = Command::new("sh");
        command.arg(hook_path);
        command
    }
}

#[cfg(windows)]
fn is_sh_interpreter(interpreter: &str) -> bool {
    let name = interpreter_name(interpreter);
    name.eq_ignore_ascii_case("sh") || name.eq_ignore_ascii_case("sh.exe")
}

#[cfg(windows)]
fn shell_hook_command(hook_path: &Path, args: &[String]) -> Command {
    if let Some(sh) = windows_shell() {
        let mut command = Command::new(sh);
        command.args(args);
        command.arg(hook_path);
        return command;
    }

    Command::new(hook_path)
}

#[cfg(windows)]
fn resolve_windows_interpreter(interpreter: &str) -> Option<PathBuf> {
    let path = Path::new(interpreter);
    if path.is_absolute() && path.is_file() {
        return Some(path.to_path_buf());
    }

    if let Some(posix_path) = interpreter.strip_prefix('/') {
        if let Some(root) = git_install_root() {
            let relative = Path::new(posix_path);
            for candidate in [root.join(relative), root.join("usr").join(relative)] {
                if let Some(found) = find_executable(&candidate) {
                    return Some(found);
                }
            }
        }
    }

    if let Ok(found) = which::which(interpreter) {
        return Some(found);
    }

    let name = interpreter_name(interpreter);
    if let Ok(found) = which::which(name) {
        return Some(found);
    }

    let root = git_install_root()?;
    [
        root.join("usr").join("bin").join(name),
        root.join("bin").join(name),
    ]
    .into_iter()
    .find_map(|candidate| find_executable(&candidate))
}

#[cfg(windows)]
fn find_executable(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }

    let has_exe_extension = matches!(
        path.extension().and_then(|extension| extension.to_str()),
        Some(extension) if extension.eq_ignore_ascii_case("exe")
    );
    if !has_exe_extension {
        let mut executable = path.as_os_str().to_owned();
        executable.push(".exe");
        let executable = PathBuf::from(executable);
        if executable.is_file() {
            return Some(executable);
        }
    }

    None
}

#[cfg(windows)]
fn git_install_root() -> Option<PathBuf> {
    let git = which::which("git").ok()?;
    git.parent()?.parent().map(Path::to_path_buf)
}

/// Path to a POSIX shell on Windows, resolved once and reused across hooks.
#[cfg(windows)]
static WINDOWS_SHELL: Lazy<Option<PathBuf>> = Lazy::new(|| {
    if let Ok(sh) = which::which("sh") {
        return Some(sh);
    }

    let root = git_install_root()?;
    [
        root.join("usr").join("bin").join("sh.exe"),
        root.join("bin").join("sh.exe"),
    ]
    .into_iter()
    .find(|path| path.exists())
});

#[cfg(windows)]
fn windows_shell() -> Option<PathBuf> {
    WINDOWS_SHELL.clone()
}

#[cfg(test)]
mod shebang_test {
    use super::parse_shebang;

    #[test]
    fn parse_shebang_returns_none_without_shebang() {
        // Arrange
        let line = "echo hello\n";

        // Act
        let shebang = parse_shebang(line);

        // Assert
        assert!(shebang.is_none());
    }

    #[test]
    fn parse_shebang_keeps_interpreter_args() {
        // Arrange
        let line = "#!/usr/bin/python3 -u\n";

        // Act
        let shebang = parse_shebang(line).expect("shebang should be parsed");

        // Assert
        assert_eq!(shebang.interpreter, "/usr/bin/python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_unwraps_env_program() {
        // Arrange
        let line = "#!/usr/bin/env python3\n";

        // Act
        let shebang = parse_shebang(line).expect("shebang should be parsed");

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert!(shebang.args.is_empty());
    }

    #[test]
    fn parse_shebang_unwraps_env_split_program() {
        // Arrange
        let line = "#!/usr/bin/env -S python3 -u\n";

        // Act
        let shebang = parse_shebang(line).expect("shebang should be parsed");

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_unwraps_attached_env_split_program() {
        // Arrange
        let line = "#!/usr/bin/env -Spython3 -u\n";

        // Act
        let shebang = parse_shebang(line).expect("shebang should be parsed");

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_unwraps_long_env_split_program() {
        // Arrange
        let line = "#!/usr/bin/env --split-string=python3 -u\n";

        // Act
        let shebang = parse_shebang(line).expect("shebang should be parsed");

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_skips_env_options_and_assignments() {
        // Arrange
        let line = "#!/usr/bin/env -S -i -u FOO -C /tmp NAME=value python3 -u\n";

        // Act
        let shebang = parse_shebang(line).expect("shebang should be parsed");

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_skips_env_option_terminator() {
        // Arrange
        let line = "#!/usr/bin/env -S -- python3 -u\n";

        // Act
        let shebang = parse_shebang(line).expect("shebang should be parsed");

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }
}

#[cfg(all(test, windows))]
mod windows_shell_test {
    #[test]
    fn windows_shell_is_resolved_from_git() {
        // Arrange
        let sh = super::windows_shell();

        // Act
        let sh = sh.expect("sh should be resolvable on Windows via Git for Windows");

        // Assert
        assert!(
            sh.is_file(),
            "resolved shell should exist on disk: {}",
            sh.display()
        );
        assert_eq!(
            sh.file_name().and_then(|name| name.to_str()),
            Some("sh.exe")
        );
    }
}

#[cfg(all(test, windows))]
mod hook_command_test {
    use std::ffi::OsStr;
    use std::path::Path;

    use super::{git_hook_command, windows_shell};

    #[test]
    fn no_shebang_runs_through_shell() {
        // Arrange
        let expected = windows_shell().expect("sh should be resolvable via Git for Windows");

        // Act
        let command = git_hook_command(Path::new("hook"), "echo hook\n");

        // Assert
        assert_eq!(Path::new(command.get_program()), expected.as_path());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("hook")]
        );
    }

    #[test]
    fn sh_shebang_runs_through_shell_with_args() {
        // Arrange
        let expected = windows_shell().expect("sh should be resolvable via Git for Windows");

        // Act
        let command = git_hook_command(Path::new("hook"), "#!/bin/sh -e\n");

        // Assert
        assert_eq!(Path::new(command.get_program()), expected.as_path());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("-e"), OsStr::new("hook")]
        );
    }

    #[test]
    fn posix_bash_shebang_runs_through_bash() {
        // Arrange
        let first_line = "#!/bin/bash\n";

        // Act
        let command = git_hook_command(Path::new("hook"), first_line);

        // Assert
        let program = command.get_program().to_string_lossy();
        assert!(
            program.to_ascii_lowercase().ends_with("bash.exe"),
            "unexpected interpreter: {program}"
        );
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("hook")]
        );
    }

    #[test]
    fn other_shebang_runs_through_interpreter() {
        // Arrange
        let first_line = "#!/usr/bin/env cmd.exe /c\n";

        // Act
        let command = git_hook_command(Path::new("hook"), first_line);

        // Assert
        let program = command.get_program().to_string_lossy();
        assert!(
            program.to_ascii_lowercase().ends_with("cmd.exe"),
            "unexpected interpreter: {program}"
        );
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![OsStr::new("/c"), OsStr::new("hook")]
        );
    }
}
