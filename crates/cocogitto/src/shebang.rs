#[cfg(any(windows, test))]
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom};
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::process::Command;

#[cfg(windows)]
use once_cell::sync::Lazy;

use crate::git::error::Git2Error;

#[cfg(any(windows, test))]
struct Shebang {
    interpreter: String,
    args: Vec<String>,
}

#[cfg(any(windows, test))]
fn parse_shebang(first_line: &str) -> Result<Option<Shebang>, Git2Error> {
    let Some(line) = first_line.strip_prefix("#!") else {
        return Ok(None);
    };
    parse_shebang_line(line.trim())
        .map(Some)
        .ok_or_else(|| Git2Error::GitHookInvalidShebang(first_line.trim_end().to_owned()))
}

#[cfg(any(windows, test))]
fn parse_shebang_line(line: &str) -> Option<Shebang> {
    if line.is_empty() {
        return None;
    }
    let (interpreter, rest) = match line.split_once(|character: char| character.is_whitespace()) {
        Some((interpreter, rest)) => (interpreter, rest.trim_start()),
        None => (line, ""),
    };
    let args = if rest.is_empty() {
        Vec::new()
    } else {
        split_shebang_args(rest)?
    };

    if interpreter_name(interpreter).eq_ignore_ascii_case("env") {
        return parse_env_shebang(args);
    }

    Some(Shebang {
        interpreter: interpreter.to_owned(),
        args,
    })
}

#[cfg(any(windows, test))]
fn split_shebang_args(value: &str) -> Option<Vec<String>> {
    shell_words::split(value).ok()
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
            push_env_split_tokens(&mut args, value)?;
            continue;
        }
        if let Some(value) = arg.strip_prefix("-S").filter(|value| !value.is_empty()) {
            push_env_split_tokens(&mut args, value)?;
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
        ) {
            continue;
        }
        if let Some(value) = arg.strip_prefix("-u").or_else(|| arg.strip_prefix("-C")) {
            if value.is_empty() {
                args.pop_front();
            }
            continue;
        }
        if let Some(value) = arg
            .strip_prefix("--unset")
            .or_else(|| arg.strip_prefix("--chdir"))
        {
            if value.is_empty() {
                args.pop_front();
                continue;
            }
            if value.starts_with('=') {
                continue;
            }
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
fn push_env_split_tokens(args: &mut VecDeque<String>, value: &str) -> Option<()> {
    for token in split_shebang_args(value)?.into_iter().rev() {
        args.push_front(token);
    }
    Some(())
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

pub(crate) fn hook_command(hook_path: &Path) -> Result<Command, Git2Error> {
    let mut file = File::open(hook_path)?;
    let mut magic = [0u8; 2];
    let is_native_executable = file.read(&mut magic)? == magic.len() && magic == *b"MZ";
    let first_line = if is_native_executable {
        String::new()
    } else {
        file.seek(SeekFrom::Start(0))?;
        let mut reader = io::BufReader::new(file);
        let mut first_line = String::new();
        reader.read_line(&mut first_line)?;
        first_line
    };

    git_hook_command(hook_path, &first_line, is_native_executable)
}

/// Build the command used to execute a git hook.
///
/// On Windows, native executables run directly, hooks without a shebang and
/// `sh` hooks run through Git's POSIX shell, and other shebang hooks run
/// through the interpreter from the shebang. On Unix, shebang hooks are
/// executed directly.
#[cfg(windows)]
fn git_hook_command(
    hook_path: &Path,
    first_line: &str,
    is_native_executable: bool,
) -> Result<Command, Git2Error> {
    if is_native_executable {
        return Ok(Command::new(hook_path));
    }

    let Some(shebang) = parse_shebang(first_line)? else {
        return shell_hook_command(windows_shell(), hook_path, &[]);
    };

    if is_sh_interpreter(&shebang.interpreter) {
        return shell_hook_command(windows_shell(), hook_path, &shebang.args);
    }

    let program = resolve_windows_interpreter(&shebang.interpreter)
        .ok_or_else(|| Git2Error::GitHookInterpreterNotFound(shebang.interpreter.clone()))?;
    let mut command = Command::new(program);
    command.args(&shebang.args);
    command.arg(hook_path);
    Ok(command)
}

#[cfg(not(windows))]
fn git_hook_command(
    hook_path: &Path,
    first_line: &str,
    is_native_executable: bool,
) -> Result<Command, Git2Error> {
    if is_native_executable || first_line.starts_with("#!") {
        Ok(Command::new(hook_path))
    } else {
        let mut command = Command::new("sh");
        command.arg(hook_path);
        Ok(command)
    }
}

#[cfg(windows)]
fn is_sh_interpreter(interpreter: &str) -> bool {
    let name = interpreter_name(interpreter);
    name.eq_ignore_ascii_case("sh") || name.eq_ignore_ascii_case("sh.exe")
}

#[cfg(windows)]
fn shell_hook_command(
    shell: Option<PathBuf>,
    hook_path: &Path,
    args: &[String],
) -> Result<Command, Git2Error> {
    let sh = shell.ok_or(Git2Error::GitHookShellNotFound)?;
    let mut command = Command::new(sh);
    command.args(args);
    command.arg(hook_path);
    Ok(command)
}

#[cfg(windows)]
fn resolve_windows_interpreter(interpreter: &str) -> Option<PathBuf> {
    let path = Path::new(interpreter);
    if path.is_absolute() && path.is_file() {
        return Some(path.to_path_buf());
    }

    if let Some(posix_path) = interpreter.strip_prefix('/') {
        if let Some(root) = discovered_git_root() {
            let relative = Path::new(posix_path);
            for candidate in [root.join(relative), root.join("usr").join(relative)] {
                if let Some(found) = find_executable(&candidate) {
                    return Some(found);
                }
            }
        }
    }

    let name = interpreter_name(interpreter);
    if let Ok(found) = which::which(name) {
        return Some(found);
    }
    if name != interpreter {
        if let Ok(found) = which::which(interpreter) {
            return Some(found);
        }
    }
    None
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
fn git_install_root(git_executable: &Path) -> Option<PathBuf> {
    git_executable.parent()?.parent().map(Path::to_path_buf)
}

#[cfg(windows)]
static GIT_EXECUTABLE: Lazy<Option<PathBuf>> = Lazy::new(|| which::which("git").ok());

#[cfg(windows)]
fn discovered_git_root() -> Option<PathBuf> {
    git_install_root(GIT_EXECUTABLE.as_deref()?)
}

#[cfg(windows)]
fn find_in_git_install(root: &Path, name: &str) -> Option<PathBuf> {
    [
        root.join("usr").join("bin").join(name),
        root.join("bin").join(name),
    ]
    .into_iter()
    .find_map(|candidate| find_executable(&candidate))
}

#[cfg(windows)]
// try find first on path, then try in git install root
fn resolve_windows_shell(
    sh_on_path: Option<PathBuf>,
    git_executable: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(sh) = sh_on_path {
        return Some(sh);
    }

    let root = git_install_root(git_executable?)?;
    find_in_git_install(&root, "sh.exe")
}

/// Path to a POSIX shell on Windows, resolved once and reused across hooks.
#[cfg(windows)]
static WINDOWS_SHELL: Lazy<Option<PathBuf>> = Lazy::new(|| {
    let sh_on_path = which::which("sh").ok();
    resolve_windows_shell(sh_on_path, GIT_EXECUTABLE.as_deref())
});

#[cfg(windows)]
fn windows_shell() -> Option<PathBuf> {
    WINDOWS_SHELL.clone()
}

#[cfg(test)]
mod shebang_test {
    use super::{parse_shebang, Shebang};
    use crate::git::error::Git2Error;

    fn parse_line(line: &str) -> Shebang {
        parse_shebang(line)
            .expect("shebang line should be valid")
            .expect("shebang should be present")
    }

    #[test]
    fn parse_shebang_returns_none_without_shebang() {
        // Arrange
        let line = "echo hello\n";

        // Act
        let shebang = parse_shebang(line).expect("non-shebang line should not fail");

        // Assert
        assert!(shebang.is_none());
    }

    #[test]
    fn parse_shebang_rejects_empty_shebang() {
        // Act
        let error = match parse_shebang("#!\n") {
            Err(error) => error,
            Ok(_) => panic!("empty shebang should fail"),
        };

        // Assert
        assert!(matches!(error, Git2Error::GitHookInvalidShebang(_)));
    }

    #[test]
    fn parse_shebang_keeps_interpreter_args() {
        // Arrange
        let line = "#!/usr/bin/python3 -u\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "/usr/bin/python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_unwraps_env_program() {
        // Arrange
        let line = "#!/usr/bin/env python3\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert!(shebang.args.is_empty());
    }

    #[test]
    fn parse_shebang_unwraps_env_split_program() {
        // Arrange
        let line = "#!/usr/bin/env -S python3 -u\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_unwraps_attached_env_split_program() {
        // Arrange
        let line = "#!/usr/bin/env -Spython3 -u\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_unwraps_long_env_split_program() {
        // Arrange
        let line = "#!/usr/bin/env --split-string=python3 -u\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_splits_quoted_env_program() {
        // Arrange
        let line = "#!/usr/bin/env -S \"python3\" -u \"some value\"\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u", "some value"]);
    }

    #[test]
    fn parse_shebang_splits_quoted_env_split_string() {
        // Arrange
        let line = "#!/usr/bin/env --split-string=\"python3 -u\"\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_skips_env_options_and_assignments() {
        // Arrange
        let line = "#!/usr/bin/env -S -i -u FOO -C /tmp NAME=value python3 -u\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_skips_attached_env_options() {
        // Arrange
        let line = "#!/usr/bin/env -uFOO -C/tmp --unset=BAR --chdir=/var python3 -u\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }

    #[test]
    fn parse_shebang_skips_env_option_terminator() {
        // Arrange
        let line = "#!/usr/bin/env -S -- python3 -u\n";

        // Act
        let shebang = parse_line(line);

        // Assert
        assert_eq!(shebang.interpreter, "python3");
        assert_eq!(shebang.args, vec!["-u"]);
    }
}

#[cfg(all(test, windows))]
mod windows_shell_test {
    use std::fs;
    use std::path::PathBuf;

    use super::resolve_windows_shell;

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

    #[test]
    fn path_shell_takes_priority() {
        // Arrange
        let shell = PathBuf::from("sh-from-path.exe");
        let git = PathBuf::from("git-root").join("cmd").join("git.exe");

        // Act
        let resolved = resolve_windows_shell(Some(shell.clone()), Some(&git));

        // Assert
        assert_eq!(resolved, Some(shell));
    }

    #[test]
    fn shell_falls_back_to_git_install_layout() {
        for relative in [PathBuf::from("usr").join("bin"), PathBuf::from("bin")] {
            // Arrange
            let root = tempfile::tempdir().expect("temp dir should be created");
            let git = root.path().join("cmd").join("git.exe");
            fs::create_dir_all(git.parent().expect("git path should have a parent"))
                .expect("cmd dir should be created");
            fs::write(&git, "").expect("git stub should be written");
            let expected = root.path().join(&relative).join("sh.exe");
            fs::create_dir_all(expected.parent().expect("shell path should have a parent"))
                .expect("shell dir should be created");
            fs::write(&expected, "").expect("shell stub should be written");

            // Act
            let resolved = resolve_windows_shell(None, Some(&git));

            // Assert
            assert_eq!(resolved, Some(expected));
        }
    }

    #[test]
    fn shell_is_none_without_path_or_git() {
        // Act
        let resolved = resolve_windows_shell(None, None);

        // Assert
        assert_eq!(resolved, None);
    }
}

#[cfg(all(test, windows))]
mod hook_command_test {
    use std::ffi::OsStr;
    use std::path::Path;

    use super::{git_hook_command, shell_hook_command, windows_shell};
    use crate::git::error::Git2Error;

    #[test]
    fn no_shebang_runs_through_shell() {
        // Arrange
        let expected = windows_shell().expect("sh should be resolvable via Git for Windows");

        // Act
        let command = git_hook_command(Path::new("hook"), "echo hook\n", false)
            .expect("command should be built");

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
        let command = git_hook_command(Path::new("hook"), "#!/bin/sh -e\n", false)
            .expect("command should be built");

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
        let command = git_hook_command(Path::new("hook"), first_line, false)
            .expect("command should be built");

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
        let command = git_hook_command(Path::new("hook"), first_line, false)
            .expect("command should be built");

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

    #[test]
    fn native_executable_runs_directly() {
        // Arrange
        let hook = Path::new("hook");

        // Act
        let command = git_hook_command(hook, "", true).expect("executable command should be built");

        // Assert
        assert_eq!(Path::new(command.get_program()), hook);
        assert!(command.get_args().next().is_none());
    }

    #[test]
    fn missing_shell_returns_actionable_error() {
        // Act
        let result = shell_hook_command(None, Path::new("hook"), &[]);

        // Assert
        assert!(matches!(result, Err(Git2Error::GitHookShellNotFound)));
        let message = Git2Error::GitHookShellNotFound.to_string();
        assert!(message.contains("Git for Windows"));
        assert!(message.contains("sh.exe"));
    }

    #[test]
    fn missing_interpreter_returns_actionable_error() {
        // Act
        let result = git_hook_command(
            Path::new("hook"),
            "#!/usr/bin/env missing-interpreter-for-test\n",
            false,
        );

        // Assert
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("missing interpreter should fail"),
        };
        assert!(matches!(
            error,
            Git2Error::GitHookInterpreterNotFound(ref interpreter)
                if interpreter == "missing-interpreter-for-test"
        ));
        assert!(error.to_string().contains("missing-interpreter-for-test"));
    }
}
