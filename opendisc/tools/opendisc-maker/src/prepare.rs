//! Running a kit's prepare program (`docs/disc-kits.md`, "Prepare programs"): a plain program
//! on the host with a line-based JSON protocol on stdout.

use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use opendisc_media::recipe::{Preparer, Progress};

/// Version of the prepare interface, in `OPENDISC_PREPARE`.
pub const PREPARE: u32 = 0;

/// A kit's prepare program, ready to run.
pub struct HostPreparer {
    kit_dir: PathBuf,
    program: PathBuf,
    /// Lines the program printed that aren't interface messages (its own log, stderr).
    log: Box<dyn FnMut(&str)>,
}

/// One line of the program's stdout.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Identified { title: String, input: String },
    Progress(Progress),
    Error(String),
    Other(String),
}

fn parse_line(line: &str) -> Line {
    let other = || Line::Other(line.to_string());
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
        return other();
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let n = |k: &str| v.get(k).and_then(|x| x.as_u64());
    match s("event").as_deref() {
        Some("identified") => match (s("title"), s("input")) {
            (Some(title), Some(input)) => Line::Identified { title, input },
            _ => other(),
        },
        Some("progress") => Line::Progress(Progress::Preparing {
            message: s("message").unwrap_or_default(),
            done: n("done"),
            total: n("total"),
        }),
        Some("error") => Line::Error(s("message").unwrap_or_else(|| "(no message)".into())),
        _ => other(),
    }
}

impl HostPreparer {
    /// The prepare program `program` (relative, from the recipe) of the kit in `kit_dir`.
    pub fn new(
        kit_dir: &Path,
        program: &str,
        log: impl FnMut(&str) + 'static,
    ) -> std::io::Result<Self> {
        let kit_dir = std::fs::canonicalize(kit_dir)?;
        Ok(HostPreparer {
            program: kit_dir.join(program),
            kit_dir,
            log: Box::new(log),
        })
    }

    /// The prepare program the kit's recipe names, if any.
    pub fn for_kit(
        kit_dir: &Path,
        log: impl FnMut(&str) + 'static,
    ) -> Result<Option<Self>, String> {
        let recipe = opendisc_media::recipe::Recipe::load(kit_dir).map_err(|e| e.to_string())?;
        let Some(program) = recipe.and_then(|r| r.prepare) else {
            return Ok(None);
        };
        Self::new(kit_dir, &program, log)
            .map(Some)
            .map_err(|e| format!("{}: {e}", kit_dir.display()))
    }

    /// Runs the program with `args`. Returns its interface messages in order and whether it
    /// exited 0.
    fn run(
        &mut self,
        args: &[OsString],
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(Vec<Line>, bool), String> {
        if !self.program.is_file() {
            return Err(format!("{} is missing", self.program.display()));
        }
        let mut child = Command::new(&self.program)
            .args(args)
            .current_dir(&self.kit_dir)
            .env("OPENDISC_PREPARE", PREPARE.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("can't start {}: {e}", self.program.display()))?;
        // stderr is only logged; read it on its own thread so neither pipe fills up.
        let stderr = child.stderr.take().expect("piped");
        let errs = std::thread::spawn(move || {
            BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
                .collect::<Vec<_>>()
        });
        let mut lines = Vec::new();
        for line in BufReader::new(child.stdout.take().expect("piped"))
            .lines()
            .map_while(Result::ok)
        {
            match parse_line(&line) {
                Line::Progress(p) => progress(p),
                Line::Other(text) => (self.log)(&text),
                l => lines.push(l),
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        let errs = errs.join().unwrap_or_default();
        for e in &errs {
            (self.log)(e);
        }
        if !status.success() && first_error(&lines).is_none() {
            // No message from the program: the end of its stderr says more than the status.
            let tail = errs.iter().rev().take(3).rev().cloned().collect::<Vec<_>>();
            lines.push(Line::Error(format!(
                "{} exited ({status}){}",
                self.program.display(),
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(": {}", tail.join(" / "))
                }
            )));
        }
        Ok((lines, status.success()))
    }
}

fn absolute_all(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    inputs
        .iter()
        .map(|p| std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display())))
        .collect()
}

fn input_args(inputs: &[PathBuf]) -> Vec<OsString> {
    inputs
        .iter()
        .flat_map(|p| [OsString::from("--input"), p.clone().into_os_string()])
        .collect()
}

fn first_error(lines: &[Line]) -> Option<String> {
    lines.iter().find_map(|l| match l {
        Line::Error(m) => Some(m.clone()),
        _ => None,
    })
}

impl Preparer for HostPreparer {
    fn identify(&mut self, inputs: &[PathBuf]) -> Result<(String, String), String> {
        let inputs = absolute_all(inputs)?;
        let mut args = vec![OsString::from("identify")];
        args.extend(input_args(&inputs));
        let (lines, ok) = self.run(&args, &mut |_| {})?;
        if let Some(e) = first_error(&lines) {
            return Err(e);
        }
        match lines.into_iter().find_map(|l| match l {
            Line::Identified { title, input } => Some((title, input)),
            _ => None,
        }) {
            Some(found) if ok => Ok(found),
            _ => Err("the kit's prepare program didn't say what this copy is".into()),
        }
    }

    fn build(
        &mut self,
        inputs: &[PathBuf],
        title: &str,
        input: &str,
        out: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), String> {
        let inputs = absolute_all(inputs)?;
        let out = std::fs::canonicalize(out).map_err(|e| format!("{}: {e}", out.display()))?;
        let mut args = vec![OsString::from("build")];
        args.extend(input_args(&inputs));
        args.extend(["--title", title, "--input-name", input, "--out"].map(OsString::from));
        args.push(out.into_os_string());
        let (lines, ok) = self.run(&args, progress)?;
        match (first_error(&lines), ok) {
            (None, true) => Ok(()),
            (Some(e), _) => Err(e),
            (None, false) => Err("the kit's prepare program failed".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    /// A kit whose prepare program is a shell script.
    fn kit(dir: &Path, script: &str) {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(
            dir.join("recipe.toml"),
            "format = 1\nprepare = \"bin/prepare\"\n[[title]]\n\
             id = \"gog:1000000001\"\ntitle = \"T\"\n\
             [[title.launch]]\nplatform = \"windows-x86_64\"\nexec = \"main.exe\"\n\
             [[title.input]]\nname = \"Disc\"\nkind = \"prepare\"\n",
        )
        .unwrap();
        let p = dir.join("bin/prepare");
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn preparer(dir: &Path) -> (HostPreparer, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        let p = HostPreparer::for_kit(dir, move |s| l.lock().unwrap().push(s.to_string()))
            .unwrap()
            .expect("has a prepare program");
        (p, log)
    }

    const SCRIPT: &str = r#"
[ "$OPENDISC_PREPARE" = 0 ] || { echo '{"event":"error","message":"no OPENDISC_PREPARE"}'; exit 2; }
[ -f recipe.toml ] || { echo '{"event":"error","message":"wrong working dir"}'; exit 2; }
cmd=$1; shift
while [ $# -gt 0 ]; do
  case $1 in --input) input=$2;; --out) out=$2;; --title) title=$2;; esac; shift 2
done
echo "a log line"
echo "to stderr" >&2
case $cmd in
identify)
  if grep -q good "$input"; then
    echo '{"event":"identified","title":"gog:1000000001","input":"Disc"}'
  else
    echo '{"event":"error","message":"This is the European disc"}'; exit 1
  fi;;
build)
  echo '{"event":"progress","message":"Unpacking","done":1,"total":2}'
  echo "$title" > "$out/main.exe"
  echo '{"event":"progress","message":"Unpacking","done":2,"total":2}';;
esac
"#;

    #[test]
    fn runs_the_interface() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("kit");
        kit(&dir, SCRIPT);
        let (mut p, log) = preparer(&dir);
        let good = t.path().join("good.iso");
        std::fs::write(&good, "good").unwrap();
        let (title, input) = p.identify(std::slice::from_ref(&good)).unwrap();
        assert_eq!(input, "Disc");

        let out = t.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut steps = Vec::new();
        p.build(&[good], &title, &input, &out, &mut |s| steps.push(s))
            .unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(
            std::fs::read_to_string(out.join("main.exe"))
                .unwrap()
                .trim(),
            title
        );
        let log = log.lock().unwrap();
        assert!(log.iter().any(|l| l == "a log line") && log.iter().any(|l| l == "to stderr"));
    }

    #[test]
    fn passes_on_the_programs_reason() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("kit");
        kit(&dir, SCRIPT);
        let (mut p, _) = preparer(&dir);
        let bad = t.path().join("pal.iso");
        std::fs::write(&bad, "pal").unwrap();
        assert_eq!(p.identify(&[bad]).unwrap_err(), "This is the European disc");

        // A program that dies without a message: its stderr says why.
        kit(&dir, "echo 'segfault in unpack' >&2; exit 139");
        let (mut p, _) = preparer(&dir);
        let err = p.identify(&[t.path().join("pal.iso")]).unwrap_err();
        assert!(err.contains("segfault in unpack"), "{err}");
    }
}
