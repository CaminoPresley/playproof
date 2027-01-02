//! Saves and restores versions of the game with git, without touching anything git ignores.
use crate::score::features::{self, File, Files};
use crate::tools;
use anyhow::{Context as _, Result, bail};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub struct Git {
    program: PathBuf,
    /// Top folder of the working files.
    pub top: PathBuf,
    /// The git folder of this working tree.
    pub folder: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Changed {
    pub path: String,
    /// Blob ids. None: the file is not in that version.
    pub old: Option<String>,
    pub new: Option<String>,
    /// A submodule or another repository inside this one. git saves only a pointer to it.
    pub nested: bool,
}

const TIMEOUT: Duration = Duration::from_secs(1800);

impl Git {
    pub fn open(root: &Path) -> Result<Self> {
        let program = tools::find("git").context("git is not installed: https://git-scm.com/downloads")?;
        let mut git = Self { program, top: root.to_path_buf(), folder: PathBuf::new() };
        let found = git.run(&["rev-parse", "--show-toplevel", "--absolute-git-dir"]);
        let found = found.with_context(|| {
            format!("{} must be a git repository, so that attempts can be undone. `git init` makes one", root.display())
        })?;
        let mut lines = found.lines();
        git.top = lines.next().context("git did not name the top folder")?.into();
        git.folder = lines.next().context("git did not name its own folder")?.into();
        Ok(git)
    }

    fn command(&self, index: Option<&Path>) -> Command {
        let mut command = Command::new(&self.program);
        // The game's hooks and watchers must not run or change files while versions are swapped.
        command.args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "-c", "core.quotePath=false"]);
        command.current_dir(&self.top);
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX", "GIT_EXTERNAL_DIFF"] {
            command.env_remove(name);
        }
        if let Some(index) = index {
            command.env("GIT_INDEX_FILE", index);
        }
        command
    }

    fn try_run(&self, args: &[&str], index: Option<&Path>) -> Result<tools::Output> {
        tools::capture(self.command(index).args(args), TIMEOUT)
    }

    fn run_in(&self, args: &[&str], index: Option<&Path>) -> Result<String> {
        let output = self.try_run(args, index)?;
        if !output.success() {
            bail!("git {} failed: {}", args.first().unwrap_or(&""), output.stderr.trim());
        }
        Ok(output.stdout.trim_end_matches(['\n', '\r']).to_owned())
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        self.run_in(args, None)
    }

    pub fn test(&self, args: &[&str]) -> Result<bool> {
        Ok(self.try_run(args, None)?.success())
    }

    pub fn head(&self) -> Result<String> {
        self.run(&["rev-parse", "--verify", "HEAD^{commit}"]).context("the repository has no commit yet")
    }

    /// None when no branch is checked out.
    pub fn branch(&self) -> Result<Option<String>> {
        let output = self.try_run(&["symbolic-ref", "--quiet", "--short", "HEAD"], None)?;
        Ok(output.success().then(|| output.stdout.trim().to_owned()))
    }

    pub fn tree(&self, commit: &str) -> Result<String> {
        self.run(&["rev-parse", &format!("{commit}^{{tree}}")])
    }

    fn index(&self) -> PathBuf {
        self.folder.join("playproof").join("index")
    }

    /// Writes all files as they are now, with the untracked ones, into git. Returns the tree. Moves nothing.
    pub fn snapshot(&self) -> Result<String> {
        let index = self.index();
        std::fs::create_dir_all(index.parent().context("git's folder has no path")?)?;
        // Starting from the real index spares git from reading every file again.
        match std::fs::copy(self.folder.join("index"), &index) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        self.run_in(&["add", "--all", "--", "."], Some(&index)).context("cannot save the files")?;
        self.run_in(&["write-tree"], Some(&index))
    }

    /// Makes a commit and a reference that keeps it from being cleaned up. Runs no hooks, moves no branch.
    pub fn save(&self, tree: &str, parent: &str, message: &str, reference: &str) -> Result<String> {
        let named = self.test(&["config", "user.name"])? && self.test(&["config", "user.email"])?;
        let mut args =
            if named { vec![] } else { vec!["-c", "user.name=playproof", "-c", "user.email=playproof@localhost"] };
        args.extend(["commit-tree", "--no-gpg-sign", tree, "-p", parent, "-m", message]);
        let commit = self.run(&args)?;
        self.run(&["update-ref", reference, &commit])?;
        Ok(commit)
    }

    /// What is staged, as a tree. It can differ from the files.
    pub fn staged(&self) -> Result<String> {
        // On a copy, because git wants to lock the one it reads.
        let copy = self.folder.join("playproof").join("staged");
        match std::fs::copy(self.folder.join("index"), &copy) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let _ = std::fs::remove_file(&copy);
            }
            done => drop(done.context("cannot read git's index")?),
        }
        self.run_in(&["write-tree"], Some(&copy))
            .context("some files have conflicts that are not resolved yet. Resolve them first")
    }

    /// Fails when going from the files `now` to `tree` would overwrite files that git ignores. No snapshot holds those.
    pub fn nothing_in_the_way(&self, now: &str, tree: &str) -> Result<()> {
        let changed = self.changed(now, tree)?;
        // Without the case of letters: `player.cs` is `Player.cs` on Windows and macOS.
        let leaves: HashSet<String> =
            changed.iter().filter(|change| change.new.is_none()).map(|change| change.path.to_lowercase()).collect();
        let stays = |path: &Path| {
            let name = path.strip_prefix(&self.top).unwrap_or(path).to_string_lossy();
            let name = if cfg!(windows) { name.replace('\\', "/") } else { name.into_owned() };
            !leaves.contains(&name.to_lowercase())
        };
        let mut found = vec![];
        for change in changed.iter().filter(|change| change.old.is_none()) {
            let path = self.top.join(&change.path);
            let parents = path.ancestors().skip(1).take_while(|parent| *parent != self.top);
            found.extend(parents.filter(|parent| !parent.is_dir() && is_there(parent)).map(Path::to_owned));
            if path.is_dir() && !path.is_symlink() {
                let all = ignore::WalkBuilder::new(&path).standard_filters(false).build().flatten();
                found.extend(all.map(|entry| entry.into_path()).filter(|path| !path.is_dir()));
            } else if is_there(&path) {
                found.push(path);
            }
        }
        found.retain(|path| stays(path));
        if found.is_empty() {
            return Ok(());
        }
        let list = crate::score::names(found.iter().map(|path| path.display().to_string()));
        bail!(
            "git ignores these files, so they are not saved, and putting back a version of the game would overwrite \
             them: {list}. Move them away first. Nothing was changed"
        )
    }

    /// Makes the files equal to `tree`. `now` is a fresh snapshot of them, already saved by the caller.
    /// git refuses, and changes nothing, when a file was edited after that snapshot. This also replaces git's index, so
    /// what was staged is saved under the reference `spare` when no other version holds it.
    pub fn put(&self, now: &str, tree: &str, spare: &str) -> Result<()> {
        self.ready(now, tree, spare)?.put()
    }

    /// Does everything that can fail before `put` changes a file, and keeps other git programs out from then on.
    pub fn ready<'a>(&'a self, now: &'a str, tree: &'a str, spare: &str) -> Result<Ready<'a>> {
        self.nothing_in_the_way(now, tree)?;
        // git changes its index by writing the lock file and renaming it. Taken first, so nobody else can do so meanwhile.
        let lock = IndexLock::take(self.folder.join("index.lock"))?;
        let staged = self.staged()?;
        if ![now, tree, &self.tree("HEAD")?].contains(&staged.as_str()) {
            self.save(&staged, "HEAD", "what was staged", &format!("{spare}/{staged}"))?;
        }
        Ok(Ready { git: self, lock, now, tree })
    }

    pub fn changed(&self, from: &str, to: &str) -> Result<Vec<Changed>> {
        let text = self.run(&["diff-tree", "-r", "-z", "--raw", "--no-renames", "--no-abbrev", from, to])?;
        let mut parts = text.split('\0').filter(|part| !part.is_empty());
        let mut changed = vec![];
        while let (Some(what), Some(path)) = (parts.next(), parts.next()) {
            let fields: Vec<&str> = what.trim_start_matches(':').split(' ').collect();
            let [old_mode, new_mode, old, new, ..] = fields[..] else { bail!("cannot read git's list of changes") };
            let blob = |mode: &str, id: &str| (mode != "000000").then(|| id.to_owned());
            changed.push(Changed {
                path: path.to_owned(),
                old: blob(old_mode, old),
                new: blob(new_mode, new),
                nested: old_mode == "160000" || new_mode == "160000",
            });
        }
        Ok(changed)
    }

    /// Submodules with changes of their own, which a snapshot would miss.
    pub fn dirty_submodules(&self) -> Result<Vec<String>> {
        let text = self.run(&["status", "--porcelain=v2", "-z", "--ignore-submodules=none"])?;
        let lines = text.split('\0').filter_map(|line| {
            let mut fields = line.splitn(9, ' ');
            let kind = fields.next()?;
            let state = fields.nth(1)?;
            let path = fields.nth(5)?;
            (kind == "1" && state.starts_with('S') && state != "S...").then(|| path.to_owned())
        });
        Ok(lines.collect())
    }

    /// Both sides of a change, for `features::compare`.
    pub fn files(&self, changed: &[Changed]) -> Result<(Files, Files)> {
        let (mut old, mut new) = (Files::new(), Files::new());
        for (files, pick) in [(&mut old, (|c| &c.old) as fn(&Changed) -> &Option<String>), (&mut new, |c| &c.new)] {
            let wanted: Vec<(&str, &str)> = changed
                .iter()
                .filter(|c| !c.nested)
                .filter_map(|c| Some((c.path.as_str(), pick(c).as_deref()?)))
                .collect();
            for ((path, id), (size, bytes)) in wanted.iter().zip(self.blobs(&wanted)?) {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                files.insert(path.to_string(), File { id: id.to_string(), size, text });
            }
        }
        Ok((old, new))
    }

    /// The files of `tree` that mention one of these names, without those in `except`.
    pub fn mentions(&self, tree: &str, names: &[&str], except: &[Changed]) -> Result<Files> {
        if names.is_empty() {
            return Ok(Files::new());
        }
        // In a file, because a big change has more names than fit on a command line.
        let list = self.folder.join("playproof").join("names");
        std::fs::write(&list, names.join("\n"))?;
        let list = list.to_string_lossy();
        let args = ["grep", "-l", "-z", "-I", "--word-regexp", "--fixed-strings", "-f", &list, tree];
        let output = self.try_run(&args, None)?;
        // 1: no file mentions them.
        if !output.status.and_then(|status| status.code()).is_some_and(|code| code <= 1) {
            bail!("git grep failed: {}", output.stderr.trim());
        }
        let paths = output.stdout.split('\0').filter_map(|line| Some((line.split_once(':')?.1, line)));
        let wanted: Vec<(&str, &str)> = paths
            .filter(|(path, _)| features::is_read(path) && !except.iter().any(|changed| changed.path == *path))
            .collect();
        let blobs = self.blobs(&wanted)?;
        let file = |((path, id), (size, bytes)): (&(&str, &str), (u64, Vec<u8>))| {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            (path.to_string(), File { id: id.to_string(), size, text })
        };
        Ok(wanted.iter().zip(blobs).map(file).collect())
    }

    /// Size of each blob, and its contents when `features` reads that kind of file.
    fn blobs(&self, wanted: &[(&str, &str)]) -> Result<Vec<(u64, Vec<u8>)>> {
        if wanted.is_empty() {
            return Ok(vec![]);
        }
        let list: String = wanted
            .iter()
            .map(|(path, id)| format!("{} {id}\n", if features::is_read(path) { "contents" } else { "info" }))
            .collect();
        let input = self.folder.join("playproof").join("blobs");
        std::fs::write(&input, list)?;
        let output = self
            .command(None)
            .args(["cat-file", "--batch-command"])
            .stdin(std::fs::File::open(&input)?)
            .stderr(Stdio::inherit())
            .output()
            .context("cannot read files from git")?;
        let (mut rest, mut blobs) = (&output.stdout[..], vec![]);
        for (path, _) in wanted {
            let end = rest.iter().position(|byte| *byte == b'\n').context("git stopped answering")?;
            let size: usize = std::str::from_utf8(&rest[..end])?
                .rsplit(' ')
                .next()
                .unwrap_or("")
                .parse()
                .context("git lost a file")?;
            rest = &rest[end + 1..];
            let mut bytes = vec![];
            if features::is_read(path) {
                bytes = rest.get(..size).context("git stopped answering")?.to_vec();
                rest = &rest[size + 1..];
            }
            blobs.push((size as u64, bytes));
        }
        Ok(blobs)
    }

    /// The tree of `ours` with the change from `base` to `theirs` added. Err holds the files that conflict.
    pub fn merge(&self, base: &str, ours: &str, theirs: &str) -> Result<std::result::Result<String, String>> {
        let base = format!("--merge-base={base}");
        let output =
            self.try_run(&["merge-tree", "--write-tree", "--name-only", "--no-messages", &base, ours, theirs], None)?;
        let mut lines = output.stdout.lines();
        let tree = lines.next().unwrap_or_default().to_owned();
        match output.status.and_then(|status| status.code()) {
            Some(0) => Ok(Ok(tree)),
            Some(1) => Ok(Err(lines.filter(|line| !line.is_empty()).collect::<Vec<_>>().join(", "))),
            _ => bail!("git merge-tree failed (it needs git 2.40 or newer): {}", output.stderr.trim()),
        }
    }
}

/// The files can go from `now` to `tree`.
pub struct Ready<'a> {
    git: &'a Git,
    lock: IndexLock,
    now: &'a str,
    tree: &'a str,
}

impl Ready<'_> {
    pub fn put(self) -> Result<()> {
        let Self { git, lock, now, tree } = self;
        let index = git.index();
        git.run_in(&["read-tree", "-m", "-u", now, tree], Some(&index)).context("cannot put the files back")?;
        lock.hand_over(&std::fs::read(&index)?, &git.folder.join("index"))?;
        let after = git.snapshot()?;
        if after != tree {
            let left = names(&git.changed(tree, &after)?);
            bail!(
                "some files could not be restored, maybe because a program still uses them: {left}. Close it and run the command again"
            );
        }
        Ok(())
    }
}

/// Also true for a link that leads nowhere.
fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

struct IndexLock {
    path: PathBuf,
    file: Option<std::fs::File>,
}

impl IndexLock {
    fn take(path: PathBuf) -> Result<Self> {
        let file = std::fs::File::options().write(true).create_new(true).open(&path);
        let file = file.with_context(|| {
            format!("another git program is using this repository ({} exists). No file was changed", path.display())
        })?;
        Ok(Self { path, file: Some(file) })
    }

    fn hand_over(mut self, content: &[u8], index: &Path) -> Result<()> {
        let mut file = self.file.take().context("the lock was handed over already")?;
        let done = file.write_all(content).and_then(|()| {
            drop(file);
            std::fs::rename(&self.path, index)
        });
        if done.is_err() {
            let _ = std::fs::remove_file(&self.path);
        }
        done.context("the files are restored, but git's index is not. Run `git reset` to repair it")
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub fn names(changed: &[Changed]) -> String {
    crate::score::names(changed.iter().map(|change| change.path.clone()))
}
