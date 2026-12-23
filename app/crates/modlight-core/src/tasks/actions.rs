//! External programs a task can run on its file ("Perform actions", `ExternalProgram`).
//!
//! The arguments are split into a vector first and the placeholders filled in after, so a
//! file name can never become more than the one argument it is (PORT.md section 5).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::l10n::{Arg, format, port, t};

/// `ExternalProgram`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ExternalProgram {
    pub is_active: bool,
    pub name: Option<String>,
    pub path: Option<String>,
    pub args: Option<String>,
    pub output_extension: Option<String>,
    pub extensions: Option<String>,
    pub hidden_window: bool,
    pub delete_input_file: bool,
}

impl Default for ExternalProgram {
    fn default() -> Self {
        ExternalProgram {
            is_active: false,
            name: None,
            path: None,
            // `'"' + $input + '"'`.
            args: Some("\"$input\"".into()),
            output_extension: None,
            extensions: None,
            hidden_window: false,
            delete_input_file: false,
        }
    }
}

/// What a run produced.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionResult {
    /// The file the task goes on with (the output when the program wrote one).
    pub path: PathBuf,
    /// The input, to delete once the task is done with it (`DeleteInputFile`).
    pub pending_delete: Option<PathBuf>,
}

impl ExternalProgram {
    /// `GetFullPath`.
    pub fn full_path(&self) -> String {
        crate::names::file_helpers::expand_folder_variables(
            self.path.as_deref().unwrap_or(""),
            false,
        )
    }

    /// `CheckExtension`: letters and digits make an extension, anything else separates.
    pub fn check_extension(&self, path: &str) -> bool {
        check_extension(path, self.extensions.as_deref().unwrap_or(""))
    }

    /// The output path for an input (`OutputExtension`).
    pub fn output_path(&self, input: &Path) -> PathBuf {
        match self
            .output_extension
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            Some(extension) => {
                let stem = input
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let extension = extension.strip_prefix('.').unwrap_or(extension);
                input.with_file_name(format!("{stem}.{extension}"))
            }
            None => input.to_path_buf(),
        }
    }

    /// The argument vector for an input and output (`CodeMenuEntryActions.Parse`).
    pub fn arguments(&self, input: &Path, output: &Path) -> Vec<String> {
        let input = input.to_string_lossy();
        let output = output.to_string_lossy();
        match self.args.as_deref().filter(|a| !a.is_empty()) {
            None => vec![input.into_owned()],
            Some(args) => crate::recording::args::split_command_line(args)
                .into_iter()
                .map(|arg| {
                    // Inside one argument the quoted forms are the plain ones: quoting is
                    // what the split already did.
                    arg.replace("%input", &input)
                        .replace("$input", &input)
                        .replace("%output", &output)
                        .replace("$output", &output)
                })
                .collect(),
        }
    }

    /// What the action is called: its name, or its program's.
    fn shown_name(&self) -> String {
        match self.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => Path::new(self.path.as_deref().unwrap_or(""))
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    /// `Run`: the program on the file, waiting for it to finish. Whether its result may be
    /// written over a file that is there is what the task's "If file exists" says. `None`:
    /// the action is not for this kind of file. Not upstream: the error, a sentence for the
    /// person. A program that had been moved, or refused its arguments, said nothing.
    pub fn run(&self, input: &Path, overwrite: bool) -> Result<Option<ActionResult>, String> {
        let program = self.full_path();
        if program.is_empty() || !input.is_file() || !self.check_extension(&input.to_string_lossy())
        {
            return Ok(None);
        }
        if !Path::new(&program).is_file() && !is_application(Path::new(&program)) {
            return Err(format(
                t(port::ActionNoProgram),
                &[Arg::from(self.shown_name()), Arg::from(program)],
            ));
        }
        let mut output = if self.args.as_deref().is_some_and(|a| !a.is_empty()) {
            self.output_path(input)
        } else {
            input.to_path_buf()
        };
        // Not upstream: the result for a capture of the same name before this one may lie
        // there, and was lost. A program that is not told the name chooses it itself.
        let is_told = |args: &str| args.contains("$output") || args.contains("%output");
        if !overwrite && !same_path(&output, input) && self.args.as_deref().is_some_and(is_told) {
            output = crate::tasks::naming::unique_file_path(&output);
        }
        let before = written(&output);
        let args = self.arguments(input, &output);
        log::info!("Action run: \"{program}\" {}", args.join(" "));
        let mut command = command(Path::new(&program), &args, input);
        // `CreateNoWindow = HiddenWindow`: on Windows a console program shows its
        // console unless the action asks for a hidden window, as upstream.
        if self.hidden_window {
            crate::components::process::no_window(&mut command);
        }
        let status = command.status().map_err(|error| {
            format(
                t(port::ActionNotStarted),
                &[Arg::from(self.shown_name()), Arg::from(error.to_string())],
            )
        })?;
        let wrote = written(&output) != before;
        if !status.success() && !wrote {
            let code = status.code().map(|code| code.to_string());
            return Err(format(
                t(port::ActionFailed),
                &[
                    Arg::from(self.shown_name()),
                    Arg::from(code.unwrap_or_else(|| status.to_string())),
                ],
            ));
        }
        // Not upstream: only what this run has written. A program that failed, or does not
        // write over files (ffmpeg), left an older picture there: the task went on with
        // that one, and deleted its own.
        if output.is_file() && (same_path(&output, input) || wrote) {
            let pending_delete =
                (self.delete_input_file && !same_path(&output, input)).then(|| input.to_path_buf());
            return Ok(Some(ActionResult {
                path: output,
                pending_delete,
            }));
        }
        Ok(Some(ActionResult {
            path: input.to_path_buf(),
            pending_delete: None,
        }))
    }
}

/// A Mac's application: a folder, which "Browse" lets a person pick like any program.
fn is_application(program: &Path) -> bool {
    cfg!(target_os = "macos")
        && program
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && program.is_dir()
}

/// What runs `program`. An application is started by `open`: on the file, when that is
/// all the action passes to it, or else with the arguments as they are written. `-n` and
/// `-W` make it a run of its own that ends when the person quits it, as the task waits
/// for every other program (`process.WaitForExit`).
fn command(program: &Path, args: &[String], input: &Path) -> std::process::Command {
    if !is_application(program) {
        let mut command = std::process::Command::new(program);
        command.args(args);
        return command;
    }
    let mut command = std::process::Command::new("/usr/bin/open");
    command.args(["-n", "-W", "-a"]).arg(program);
    if *args != [input.to_string_lossy()] {
        command.arg("--args");
    }
    command.args(args);
    command
}

/// When the file was written, and how much, if there is one.
fn written(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

/// Whether the output is the input itself, compared without case as upstream does
/// (`OrdinalIgnoreCase`) on every system: "a.png" with the output extension "PNG" is the
/// same file on Windows and on a Mac's usual case-insensitive volume, and deleting the
/// input would delete the output. On a case-sensitive volume they are two files, and the
/// input is kept, as upstream keeps it.
fn same_path(output: &Path, input: &Path) -> bool {
    output.to_string_lossy().to_lowercase() == input.to_string_lossy().to_lowercase()
}

/// `ExternalProgram.CheckExtension(path, extensions)`.
pub fn check_extension(path: &str, extensions: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    if extensions.trim().is_empty() {
        return true;
    }
    let lower = path.to_lowercase();
    extensions
        .split(|c: char| !c.is_alphanumeric())
        .filter(|e| !e.is_empty())
        .any(|e| lower.ends_with(&format!(".{}", e.to_lowercase())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_any_run_of_letters_and_digits() {
        assert!(check_extension("/a/b.PNG", "png jpg"));
        assert!(check_extension("/a/b.jpg", "png,jpg;gif"));
        assert!(!check_extension("/a/b.webp", "png jpg"));
        assert!(check_extension("/a/b.webp", ""));
        assert!(!check_extension("  ", ""));
    }

    #[test]
    fn placeholders_fill_whole_arguments() {
        let program = ExternalProgram {
            args: Some(r#"-i "%input" -o $output --flag"#.into()),
            output_extension: Some(".webp".into()),
            ..ExternalProgram::default()
        };
        let folder = if cfg!(windows) { "C:\\tmp\\" } else { "/tmp/" };
        let input = PathBuf::from(format!("{folder}a b; rm -rf ~.png"));
        let input = input.as_path();
        let output = program.output_path(input);
        assert_eq!(output, PathBuf::from(format!("{folder}a b; rm -rf ~.webp")));
        assert_eq!(
            program.arguments(input, &output),
            [
                "-i".to_string(),
                format!("{folder}a b; rm -rf ~.png"),
                "-o".to_string(),
                format!("{folder}a b; rm -rf ~.webp"),
                "--flag".to_string()
            ]
        );
        let bare = ExternalProgram {
            args: None,
            ..ExternalProgram::default()
        };
        assert_eq!(
            bare.arguments(input, input),
            [format!("{folder}a b; rm -rf ~.png")]
        );
        assert_eq!(
            ExternalProgram::default().arguments(input, input),
            [format!("{folder}a b; rm -rf ~.png")]
        );
    }

    /// An application picked with "Browse" is a folder: the action was skipped without a
    /// word. Only the command is looked at here, nothing is started.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_application_is_opened_on_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Some Editor.app");
        std::fs::create_dir(&app).unwrap();
        let input = Path::new("/tmp/a b.png");
        let line = |args: &str| -> Vec<String> {
            let program = ExternalProgram {
                args: Some(args.into()),
                ..ExternalProgram::default()
            };
            let command = command(&app, &program.arguments(input, input), input);
            std::iter::once(command.get_program())
                .chain(command.get_args())
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect()
        };
        let app = app.to_string_lossy();
        assert_eq!(
            line("\"$input\""),
            ["/usr/bin/open", "-n", "-W", "-a", &app, "/tmp/a b.png"]
        );
        assert_eq!(
            line("--edit $input")[5..],
            ["--args", "--edit", "/tmp/a b.png"]
        );
        // A program that is a file is run as before.
        let plain = command(Path::new("/bin/cp"), &["x".into()], input);
        assert_eq!(plain.get_program(), "/bin/cp");
        assert!(!is_application(&dir.path().join("Missing.app")));
    }

    /// A program that was moved, or refused its arguments, said nothing: the file went on
    /// as if the action had been done.
    #[cfg(unix)]
    #[test]
    fn an_action_that_did_nothing_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("a.png");
        std::fs::write(&input, b"picture").unwrap();
        let action = |path: &str, args: &str| ExternalProgram {
            name: Some("Smaller".into()),
            path: Some(path.into()),
            args: Some(args.into()),
            ..ExternalProgram::default()
        };
        let gone = action("/nowhere/pngcrush", "$input").run(&input, false);
        let text = gone.unwrap_err();
        assert!(text.contains("Smaller") && text.contains("/nowhere/pngcrush"));
        let failed = action("/usr/bin/false", "$input").run(&input, false);
        assert!(failed.unwrap_err().contains("(1)"));
        // No program at all is an entry not filled in yet, and a program that has done its
        // work is taken at that, whatever it answers.
        assert_eq!(action("", "$input").run(&input, false), Ok(None));
        let args = r#"-c "printf changed > \"$0\"; exit 3" $input"#;
        let done = action("/bin/sh", args);
        assert!(done.run(&input, false).unwrap().is_some());
        assert_eq!(std::fs::read(&input).unwrap(), b"changed");
        // For other kinds of files the action was not asked for.
        let other = ExternalProgram {
            extensions: Some("jpg".into()),
            ..action("/usr/bin/false", "$input")
        };
        assert_eq!(other.run(&input, false), Ok(None));
    }

    /// An output path that differs from the input only in case is the input itself on a
    /// Mac's usual (case-insensitive) volume as on Windows: it is never handed over for
    /// deletion, or deleting the "input" would delete the program's output, the only copy.
    #[test]
    fn an_output_differing_only_in_case_is_never_deleted() {
        let folder = if cfg!(windows) { "C:\\tmp\\" } else { "/tmp/" };
        let input = PathBuf::from(format!("{folder}shot.png"));
        let output = PathBuf::from(format!("{folder}shot.PNG"));
        assert!(same_path(&output, &input));
        assert!(!same_path(
            &PathBuf::from(format!("{folder}shot.webp")),
            &input
        ));
    }

    /// The same with a real program on a Mac: written to the same file under another case,
    /// the picture stays where it was.
    #[cfg(unix)]
    #[test]
    fn a_program_whose_output_is_its_input_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("shot.png");
        std::fs::write(&input, "picture").unwrap();
        let case_insensitive = dir.path().join("SHOT.png").exists();
        let program = ExternalProgram {
            is_active: true,
            path: Some("/usr/bin/touch".into()),
            args: Some("$output".into()),
            output_extension: Some("PNG".into()),
            delete_input_file: true,
            ..ExternalProgram::default()
        };
        let result = program.run(&input, false).unwrap().unwrap();
        assert_eq!(result.pending_delete, None);
        if case_insensitive {
            assert_eq!(std::fs::read(&result.path).unwrap(), b"picture");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_program_runs_and_its_output_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.txt");
        std::fs::write(&input, "x").unwrap();
        let program = ExternalProgram {
            is_active: true,
            path: Some("/bin/cp".into()),
            args: Some("$input $output".into()),
            output_extension: Some("out".into()),
            delete_input_file: true,
            ..ExternalProgram::default()
        };
        let result = program.run(&input, false).unwrap().unwrap();
        assert_eq!(result.path, dir.path().join("in.out"));
        assert_eq!(result.pending_delete, Some(input.clone()));
        assert!(result.path.is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_program_runs_and_its_output_is_taken_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.txt");
        std::fs::write(&input, "x").unwrap();
        // The program's path may hold environment variables, as upstream's `GetFullPath`.
        let program = ExternalProgram {
            is_active: true,
            path: Some("%SystemRoot%\\System32\\cmd.exe".into()),
            args: Some("/C copy /Y $input $output".into()),
            output_extension: Some("out".into()),
            hidden_window: true,
            delete_input_file: true,
            ..ExternalProgram::default()
        };
        let result = program.run(&input, false).unwrap().unwrap();
        assert_eq!(result.path, dir.path().join("in.out"));
        assert_eq!(result.pending_delete, Some(input.clone()));
        assert!(result.path.is_file());

        // An output that differs only in case is the input itself on Windows: it is
        // never handed over for deletion.
        let same = ExternalProgram {
            output_extension: Some("TXT".into()),
            ..program
        };
        if let Ok(Some(result)) = same.run(&input, false) {
            assert_eq!(result.pending_delete, None);
        }
        assert!(input.is_file());
    }
}
