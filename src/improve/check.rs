//! `start` and `check`: the steps that build and run the game, and decide.
use super::git::{Changed, Git, names};
use super::rules::{self, Rules};
use super::state::{self, Attempt, Kept, State, Verdict};
use super::{Status, describe, judge};
use crate::Context;
use crate::config::{self, Config};
use crate::project::Project;
use crate::score::{self, Evaluation, Instruments, features};
use crate::tools;
use anyhow::{Context as _, Result, bail, ensure};
use std::path::Path;

pub fn start(root: &Path, with: &Instruments, ctx: &Context) -> Result<Status> {
    let git = Git::open(root)?;
    let folder = state::folder(&git.folder);
    let _lock = state::lock(&folder)?;
    let old = State::load(&folder)?;
    if let Some(old) = &old {
        ensure!(
            !old.active,
            "a loop is already running on branch {}. End it with `playproof improve stop`",
            old.branch
        );
    }
    judge::uv()?;
    let project = (with.open)(root)?;
    let config = Config::load(&project.root)?;
    Rules::new(&config)?;
    let head = git.head()?;
    let tree = git.tree(&head)?;
    let changed = git.changed(&tree, &git.snapshot()?)?;
    ensure!(
        changed.is_empty() && git.dirty_submodules()?.is_empty() && git.run(&["status", "--porcelain"])?.is_empty(),
        "there are changes that are not committed: {}. Commit them first, so nothing of yours can be lost",
        names(&changed)
    );
    let game = game_folder(&git, &project.root)?;
    let settings = tools::slashes(&Path::new(&game).join(config::FILE));
    ensure!(
        !project.root.join(config::FILE).exists() || git.test(&["ls-files", "--error-unmatch", "--", &settings])?,
        "git ignores {settings}. Commit it, so an attempt cannot change how it is judged"
    );

    ctx.note("Getting OpenEvolve ready...");
    judge::prepare(&folder)?;
    let evaluation = score::evaluate_with(&project, &config, None, &[], with, ctx)?;
    if !evaluation.valid && evaluation.scan.is_none() {
        bail!("the game must build and pass its tests before it can be improved. {}", evaluation.reasons.join(" "));
    }
    let made = git.changed(&tree, &git.snapshot()?)?;
    ensure!(
        made.is_empty(),
        "these files changed while the game was built and tested: {}. If the build makes them, add them to .gitignore \
         and commit that. Then start again",
        names(&made)
    );

    let mut notes = evaluation.reasons.clone();
    notes.extend(score::not_judged(&evaluation.not_judged));
    if evaluation.metrics.get("problems") == Some(&0.0) && evaluation.bench.is_none() {
        notes.push("No change can raise the score: no problems were found and there is no benchmark. Add [bench] to playproof.toml.".into());
    }
    let id = new_id(&git)?;
    if let Some(old) = old {
        // An ended loop stays readable. Its attempts are still under its own references.
        std::fs::rename(folder.join("state.json"), folder.join(format!("{}.json", old.id)))?;
        let _ = std::fs::remove_dir_all(folder.join(old.database));
    }
    let database = "openevolve-0".to_owned();
    remove_database(&folder, &database)?;
    let entry = judge::Entry {
        number: 0,
        parent: None,
        message: "the game before the first attempt",
        code: String::new(),
        metrics: &evaluation.metrics,
        error: None,
    };
    let answer = judge::add(&folder, None, &database, &[], entry)?;
    let state = State {
        branch: format!("playproof/{id}"),
        id,
        active: true,
        game,
        came_from: git.branch()?,
        start: head.clone(),
        extensions: rules::extensions()?,
        kept: Kept { number: 0, commit: head, evaluation },
        next: 1,
        attempts: vec![],
        database,
        ranking: answer.ranking,
        suggestions: vec![],
        building_on: None,
        swapped: None,
    };
    git.run(&["switch", "--quiet", "--create", &state.branch])?;
    state.save(&folder)?;
    Ok(describe(&state, notes))
}

/// The first `improve-<n>` that has neither a branch nor saved attempts.
fn new_id(git: &Git) -> Result<String> {
    let used = git.run(&["for-each-ref", "--format=%(refname)", "refs/heads/playproof", "refs/playproof"])?;
    let taken = |id: &str| used.lines().any(|name| name.split('/').any(|part| part == id));
    Ok((1..).map(|number| format!("improve-{number}")).find(|id| !taken(id)).unwrap_or_default())
}

fn game_folder(git: &Git, root: &Path) -> Result<String> {
    let real = |path: &Path| path.canonicalize().with_context(|| format!("cannot open {}", path.display()));
    let (root, top) = (real(root)?, real(&git.top)?);
    let inside = root.strip_prefix(&top).context("the game is not inside its git repository")?;
    Ok(tools::slashes(inside))
}

/// The branch must be the loop's, and hold the best version or something made on top of it.
pub fn on_branch(git: &Git, state: &State) -> Result<()> {
    let branch = git.branch()?;
    ensure!(
        branch.as_deref() == Some(&state.branch),
        "the loop works on branch {}, but {} is checked out. Go back with `git switch {}`, or end the loop with `playproof improve stop`",
        state.branch,
        branch.as_deref().unwrap_or("no branch"),
        state.branch
    );
    let (head, kept) = (git.head()?, &state.kept.commit);
    if git.test(&["merge-base", "--is-ancestor", kept, &head])? {
        return Ok(());
    }
    // playproof stopped after it decided to keep a change, and before it moved the branch.
    if git.test(&["merge-base", "--is-ancestor", &head, kept])? {
        git.run(&["update-ref", &format!("refs/heads/{}", state.branch), kept])?;
        return Ok(());
    }
    bail!(
        "branch {} no longer contains the best version ({kept}). Bring it back with `git reset --soft {kept}`, \
         which keeps your files as they are",
        state.branch
    )
}

/// If playproof was stopped while the best version was being measured again, brings the attempt's files back.
pub fn put_swapped_back(git: &Git, state: &mut State, folder: &Path) -> Result<()> {
    let Some(commit) = state.swapped.clone() else { return Ok(()) };
    let now = git.snapshot()?;
    let wanted = git.tree(&commit)?;
    // Only when the files are still the ones playproof put there. Otherwise someone has worked on since.
    let untouched = now == git.tree(&state.kept.commit)?;
    if untouched {
        git.put(&now, &wanted)?;
    }
    state.swapped = None;
    state.save(folder)?;
    ensure!(
        untouched || now == wanted,
        "playproof was stopped while your last attempt was out of the folder, and the files changed since. That attempt \
         is saved as commit {commit}. Your files were not touched. Run the command again to go on with them"
    );
    Ok(())
}

pub fn check(root: &Path, message: &str, with: &Instruments, ctx: &Context) -> Result<Attempt> {
    let (git, _) = super::open(root)?;
    let folder = state::folder(&git.folder);
    let _lock = state::lock(&folder)?;
    let mut state = super::open(root)?.1;
    ensure!(state.active, "the loop has ended. `playproof improve start` begins a new one");
    judge::uv()?;
    ensure!(
        rules::extensions()? == state.extensions,
        "the installed extensions changed since the loop started, so scores can no longer be compared. \
         Put them back, or run `playproof improve stop` and `start` again. Your files were not touched"
    );
    on_branch(&git, &state)?;
    put_swapped_back(&git, &mut state, &folder)?;
    let nested = git.dirty_submodules()?;
    ensure!(nested.is_empty(), "submodules have changes, which playproof cannot undo: {}", nested.join(", "));

    let kept_tree = git.tree(&state.kept.commit)?;
    let head = git.head()?;
    let tree = git.snapshot()?;
    let changed = git.changed(&kept_tree, &tree)?;
    ensure!(!changed.is_empty(), "nothing changed since the best version, so there is nothing to judge");
    if let Some(change) = changed.iter().find(|change| change.nested) {
        bail!("{} is another git repository, which playproof cannot undo. Your files were not touched", change.path);
    }

    git.nothing_in_the_way(&tree, &kept_tree)?;

    // Saved before anything else happens. From here on nothing can be lost.
    let number = state.next;
    let reference = format!("refs/playproof/attempts/{}/{number}", state.id);
    let commit = git.save(&tree, &head, message, &reference)?;
    save_staged(&git, &state, &number.to_string(), &[&tree, &kept_tree, &git.tree(&head)?])?;
    state.next += 1;
    let mut attempt = Attempt {
        number,
        message: message.to_owned(),
        verdict: Verdict::NotJudged,
        score: 0.0,
        score_before: state.kept.evaluation.combined_score,
        reasons: vec![],
        not_judged: vec![],
        changed_files: changed.iter().map(|change| change.path.clone()).collect(),
        commit: commit.clone(),
        reference,
        compared_with: state.kept.commit.clone(),
        parent: state.building_on.unwrap_or(state.kept.number),
    };
    state.save(&folder)?;

    let job = Job { git: &git, folder: &folder, with, ctx };
    let judged = job.judge(&mut state, &mut attempt, &changed, &tree).and_then(|judged| {
        // What was built and measured must be what gets kept.
        let edited: Vec<Changed> =
            git.changed(&tree, &git.snapshot()?)?.into_iter().filter(|change| change.old.is_some()).collect();
        ensure!(
            edited.is_empty(),
            "these files changed while the check ran, so what was measured is not what you wrote: {}. If the build \
             changes them, run that step yourself first",
            names(&edited)
        );
        let same = git.branch()?.as_deref() == Some(&state.branch) && git.head()? == head;
        ensure!(same, "another branch or commit was checked out while the check ran");
        Ok(judged)
    });
    let (evaluation, database) = match judged {
        Ok(judged) => judged,
        Err(error) => {
            attempt.reasons = vec![format!("{error:#}")];
            state.attempts.push(attempt);
            state.save(&folder)?;
            return Err(error.context(format!("attempt {number} could not be judged. It was not undone")));
        }
    };

    // Settle the verdict first, and move files after. If playproof stops in between, `check` continues from there.
    let keep = attempt.verdict == Verdict::Kept;
    let now = git.snapshot()?;
    if now != tree {
        let during = git.changed(&tree, &now)?;
        let saved = format!("refs/playproof/during/{}/{number}", state.id);
        git.save(&now, &commit, "files as they were after the check", &saved)?;
        attempt.reasons.push(format!(
            "These files changed while the check ran, and were not judged: {}. They were taken out again and saved in {saved}. \
             If the build makes them, add them to .gitignore outside the loop.",
            names(&during)
        ));
    }
    let old_database = std::mem::replace(&mut state.database, database);
    if keep {
        state.kept = Kept { number, commit: commit.clone(), evaluation };
    }
    state.building_on = None;
    state.attempts.push(attempt.clone());
    state.save(&folder)?;
    if old_database != state.database {
        let _ = std::fs::remove_dir_all(folder.join(old_database));
    }
    // Only when the branch is still where it was.
    git.run(&["update-ref", &format!("refs/heads/{}", state.branch), &state.kept.commit, &head])?;
    git.put(&now, if keep { &tree } else { &kept_tree })?;
    Ok(attempt)
}

/// Saves what was staged when no other saved version holds it, because putting files back also replaces git's index.
pub fn save_staged(git: &Git, state: &State, name: &str, saved: &[&str]) -> Result<()> {
    let staged = git.staged()?;
    if !saved.contains(&staged.as_str()) {
        let reference = format!("refs/playproof/staged/{}/{name}", state.id);
        git.save(&staged, &state.kept.commit, "what was staged", &reference)?;
    }
    Ok(())
}

/// What every step of one check needs.
struct Job<'a> {
    git: &'a Git,
    folder: &'a Path,
    with: &'a Instruments,
    ctx: &'a Context,
}

impl Job<'_> {
    /// Fills in the verdict. Returns the evaluation, and the folder of the new OpenEvolve database.
    fn judge(
        &self,
        state: &mut State,
        attempt: &mut Attempt,
        changed: &[Changed],
        tree: &str,
    ) -> Result<(Evaluation, String)> {
        let Job { git, folder, ctx, .. } = *self;
        let number = attempt.number;
        for earlier in state.attempts.iter().filter(|earlier| earlier.verdict == Verdict::Rejected) {
            // Trying the same thing until the noise is kind is not an improvement.
            if earlier.compared_with == attempt.compared_with && git.tree(&earlier.commit)? == tree {
                attempt.verdict = Verdict::Rejected;
                attempt.score = earlier.score;
                attempt.reasons =
                    vec![format!("This is exactly attempt {}, which was already rejected.", earlier.number)];
                attempt.reasons.extend(earlier.reasons.iter().cloned());
                return Ok((state.kept.evaluation.clone(), state.database.clone()));
            }
        }
        let config = self.kept_config(state)?;
        let mut evaluation = match broken_rules(&Rules::new(&config)?, changed, &state.game) {
            Some(problem) => blocked(problem),
            None => self.evaluate(state, attempt, changed, tree, &config)?,
        };
        let size = git.run(&["diff", "--numstat", &attempt.compared_with, &attempt.commit])?;
        let lines = size.lines().flat_map(|line| line.split('\t').take(2)).filter_map(|n| n.parse::<f64>().ok()).sum();
        evaluation.metrics.insert("changed_lines".into(), lines);

        ctx.note("Asking OpenEvolve...");
        let mut code = git.run(&["diff", "--no-ext-diff", "--no-color", &state.start, &attempt.commit])?;
        if let Some((end, _)) = code.char_indices().nth(200_000) {
            code.truncate(end); // enough to tell versions apart
        }
        let database = format!("openevolve-{number}");
        remove_database(folder, &database)?;
        let entry = judge::Entry {
            number,
            parent: Some(attempt.parent),
            message: &attempt.message,
            code,
            metrics: &evaluation.metrics,
            error: (!evaluation.valid).then(|| evaluation.reasons.first().cloned().unwrap_or_default()),
        };
        let answer = judge::add(folder, Some(&state.database), &database, &state.kept_numbers(), entry)?;
        // OpenEvolve decides: an attempt is kept when it is the new best of everything tried so far.
        let keep = evaluation.valid && answer.best == number;
        attempt.verdict = if keep { Verdict::Kept } else { Verdict::Rejected };
        attempt.score = evaluation.combined_score;
        attempt.reasons = evaluation.reasons.clone();
        attempt.not_judged = evaluation.not_judged.clone();
        if !keep && evaluation.valid {
            let (score, best) = (attempt.score, attempt.score_before);
            let why = if score < best {
                format!("It made the game worse: the score went from {best:.1} to {score:.1}.")
            } else {
                format!(
                    "It made no difference that counts: the score stayed {best:.1}. Differences inside the measuring noise count as zero."
                )
            };
            attempt.reasons.insert(0, why);
        }
        state.ranking = answer.ranking;
        state.suggestions = answer.suggestions;
        Ok((evaluation, database))
    }

    /// The settings of the best version, so an attempt cannot bring its own.
    fn kept_config(&self, state: &State) -> Result<Config> {
        let path = tools::slashes(&Path::new(&state.game).join(config::FILE));
        let file = format!("{}:{path}", state.kept.commit);
        if !self.git.test(&["cat-file", "-e", &file])? {
            return Ok(Config::default());
        }
        toml::from_str(&self.git.run(&["cat-file", "blob", &file])?).with_context(|| format!("{path} is not valid"))
    }

    fn evaluate(
        &self,
        state: &mut State,
        attempt: &Attempt,
        changed: &[Changed],
        tree: &str,
        config: &Config,
    ) -> Result<Evaluation> {
        let Job { git, folder, with, ctx } = *self;
        let (old, new) = git.files(changed)?;
        let features = features::compare(&old, &new);
        if !features.tests.is_empty() {
            let list = score::names(features.tests.into_iter());
            return Ok(blocked(format!("An attempt may not change or remove tests: {list}.")));
        }
        let others = git.mentions(tree, &features.unused(), changed)?;
        let lost = features.all_lost(&others);
        let project = (with.open)(&git.top.join(&state.game))?;
        let mut before = state.kept.evaluation.clone();
        let seen = score::look(&project, config, Some(&before), &lost, with, ctx)?;
        if !seen.valid {
            return Ok(seen);
        }
        let now = score::grade(seen.clone(), config, Some(&before), &lost, with)?;

        // The computer may be faster or slower than when the best version was measured. When speed alone decides,
        // measure the best version again, right now, and compare with that.
        let faster = score::speed_part(&now, &before, config);
        let beats = |score: f64| score > before.combined_score;
        if !now.valid || faster == 1.0 || beats(now.combined_score) == beats(now.combined_score / faster) {
            return Ok(now);
        }
        ctx.note("Speed decides here, so the best version is measured again for a fair comparison...");
        let kept_tree = git.tree(&state.kept.commit)?;
        let current = git.snapshot()?;
        ensure!(current == tree, "files changed while the check ran. Run it again");
        state.swapped = Some(attempt.commit.clone());
        state.save(folder)?;
        git.put(tree, &kept_tree)?;
        let again = measure_again(&project, config, with, ctx);
        put_swapped_back_now(git, state, &kept_tree, tree, folder)?;
        let again = again?;
        if let Some(problem) = score::new_failure(before.bench.as_ref(), &again) {
            bail!(
                "the best version did worse than before when it was measured again, so nothing can be compared. {problem}"
            );
        }
        before.bench = Some(again);
        state.kept.evaluation = before.clone();
        score::grade(seen, config, Some(&before), &lost, with)
    }
}

fn remove_database(folder: &Path, name: &str) -> Result<()> {
    match std::fs::remove_dir_all(folder.join(name)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error).context("cannot remove old data"),
        _ => Ok(()),
    }
}

fn broken_rules(rules: &Rules, changed: &[Changed], game: &str) -> Option<String> {
    let found = changed.iter().filter_map(|change| Some((rules.forbid(&change.path, game)?, &change.path)));
    let found: Vec<(&str, &String)> = found.collect();
    let (what, _) = found.first()?;
    let list = score::names(found.iter().map(|(_, path)| path.to_string()));
    Some(format!(
        "An attempt may not change {what}: {list}. Change them outside the loop: stop, commit, and start again."
    ))
}

fn blocked(problem: String) -> Evaluation {
    Evaluation {
        valid: false,
        combined_score: 0.0,
        metrics: [("valid".to_owned(), 0.0), ("combined_score".to_owned(), 0.0)].into(),
        scan: None,
        bench: None,
        reasons: vec![problem],
        not_judged: vec![],
        carried: vec![],
    }
}

fn measure_again(
    project: &Project,
    config: &Config,
    with: &Instruments,
    ctx: &Context,
) -> Result<crate::bench::Report> {
    if let Some(problem) = score::build(project, config, ctx)? {
        bail!("the best version no longer builds. {problem}");
    }
    score::measure(project, config, with, ctx)
}

fn put_swapped_back_now(git: &Git, state: &mut State, kept: &str, tree: &str, folder: &Path) -> Result<()> {
    let now = git.snapshot()?;
    if now != kept {
        let saved = format!("refs/playproof/during/{}/{}-again", state.id, state.next - 1);
        git.save(&now, &state.kept.commit, "files as they were after measuring the best version again", &saved)?;
    }
    git.put(&now, tree)?;
    state.swapped = None;
    state.save(folder)
}
