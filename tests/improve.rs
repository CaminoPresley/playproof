//! Runs the whole loop on a small real game in a temporary git repository, with the real OpenEvolve.
//! The scanner and the benchmark are stand-ins, so the tests need no game window and give the same answer every time.
use playproof::bench::{self, Change, Ending, Report, Run, Summary};
use playproof::config::Config;
use playproof::improve::{self, Attempt, Verdict};
use playproof::project::{Engine, Project};
use playproof::report::{Category, Finding, Severity, fingerprint};
use playproof::score::Instruments;
use playproof::{Context, scan};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

const GAME: &str = "\
import time

FRAME_MS = 20


def jump(player):
    player['speed'] = player['power'] * 3
    player['grounded'] = False
    return player


def spawn(count):
    time.sleep(1)
    return [{'power': 1, 'id': number} for number in range(count)]


def save(path, text):
    with open(path, 'w') as file:
        time.sleep(2)
        file.write(text)
";

const TESTS: &str = "\
import sys, unittest
sys.path.insert(0, 'game')
import main

class Jump(unittest.TestCase):
    def test_speed(self):
        self.assertEqual(main.jump({'power': 2})['speed'], 6)

    def test_air(self):
        self.assertFalse(main.jump({'power': 2})['grounded'])
";

const SETTINGS: &str = "\
[commands]
build = \"uv run --no-project python -m compileall -q game\"
test = \"uv run --no-project python -m unittest discover -s tests\"

[bench]
command = [\"game\"]
";

fn open(root: &Path) -> anyhow::Result<Project> {
    Ok(Project { root: root.to_path_buf(), engine: Engine::Custom, engine_version: None })
}

/// Reports every `sleep(`, unless the line above it says not to, as ast-grep does.
fn scan(project: &Project, _: &Config, _: &scan::Options) -> anyhow::Result<scan::Report> {
    let mut findings = vec![];
    let text = std::fs::read_to_string(project.root.join("game/main.py")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if line.contains("sleep(") && !(index > 0 && lines[index - 1].contains("ast-grep-ignore")) {
            findings.push(Finding {
                rule: "sleep-in-game".into(),
                category: Category::Performance,
                severity: Severity::High,
                message: "The game waits here".into(),
                help: None,
                file: "game/main.py".into(),
                line: index + 1,
                column: 1,
                snippet: line.to_string(),
                source: "playproof".into(),
                id: String::new(),
            });
        }
    }
    fingerprint(&mut findings);
    Ok(scan::Report { project: project.clone(), findings, files: 1, skipped: vec![] })
}

/// Reads the frame time from the code. `.git/computer` says how fast the computer is right now.
fn measure(plan: &bench::Plan, _: &Context) -> anyhow::Result<Report> {
    let text = std::fs::read_to_string(plan.root.join("game/main.py"))?;
    let ms: f64 = text.lines().find_map(|line| line.strip_prefix("FRAME_MS = ")).unwrap_or("20").parse()?;
    let computer = std::fs::read_to_string(plan.root.join(".git/computer")).unwrap_or("1".into());
    let fps = 1000.0 / ms * computer.trim().parse::<f64>()?;
    let ending = if text.contains("CRASH") { Ending::Crashed } else { Ending::Ok };
    let failures = usize::from(ending == Ending::Crashed);
    let run = Run {
        ending,
        frame_ms: vec![1000.0 / fps],
        load_seconds: None,
        load_source: String::new(),
        all_frames: 1,
        cpu_percent: Some(10.0),
        memory_peak_mb: 10.0,
        memory_growth_mb_per_minute: Some(0.0),
        gpu_percent: None,
        measured_seconds: 20.0,
    };
    let summary = Summary { fps: Some(fps), failures, ..Summary::default() };
    Ok(Report { runs: vec![run], summary, frame_source: "stand-in".into(), notes: vec![] })
}

/// Anything under 5% is noise.
fn compare(before: &Report, after: &Report) -> Vec<Change> {
    let (old, new) = (before.summary.fps.unwrap(), after.summary.fps.unwrap());
    let gain = (new / old - 1.0) * 100.0;
    let verdict = match gain {
        5.0.. => bench::Verdict::Better,
        ..=-5.0 => bench::Verdict::Worse,
        _ => bench::Verdict::Same,
    };
    vec![Change { metric: "fps".into(), before: old, after: new, gain_percent: gain, noise_percent: 5.0, verdict }]
}

const WITH: Instruments = Instruments { open, scan, measure, compare };
const CTX: Context = Context { json: false };

struct Game {
    _folder: tempfile::TempDir,
    root: PathBuf,
}

impl Game {
    /// None, with a note, when this computer cannot run OpenEvolve.
    fn new() -> Option<Self> {
        Self::inside("")
    }

    /// `place` is the game's folder in its repository.
    fn inside(place: &str) -> Option<Self> {
        static READY: LazyLock<bool> = LazyLock::new(|| {
            let uv = ["run", "--no-project", "--with", "openevolve==0.4.3", "python", "-c", "import openevolve"];
            Command::new("uv").args(uv).output().is_ok_and(|output| output.status.success())
        });
        if !*READY {
            eprintln!("skipped: uv or the openevolve package is not available");
            return None;
        }
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path().join("my game");
        let game = Self { _folder: folder, root: top.join(place) };
        game.write("game/main.py", GAME);
        game.write("tests/test_jump.py", TESTS);
        game.write("playproof.toml", SETTINGS);
        game.write(".gitignore", "__pycache__/\n");
        game.write("art/hero.png", "pixels");
        game.git(&["init", "-q", "-b", "main", &top.to_string_lossy()]);
        game.git(&["config", "user.name", "Tester"]);
        game.git(&["config", "user.email", "tester@localhost"]);
        game.commit();
        Some(game)
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git").args(args).current_dir(&self.root).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "work"]);
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.root.join(path)).unwrap().replace("\r\n", "\n")
    }

    fn edit(&self, from: &str, to: &str) {
        let text = self.read("game/main.py");
        assert!(text.contains(from), "{from} is not in\n{text}");
        self.write("game/main.py", &text.replace(from, to));
    }

    fn start(&self) -> improve::Status {
        improve::start(&self.root, &WITH, &CTX).unwrap()
    }

    fn check(&self, message: &str) -> Attempt {
        improve::check(&self.root, message, &WITH, &CTX).unwrap()
    }

    /// Checks a change that must be refused, and that the files are back afterwards.
    fn refused(&self, message: &str, because: &str) -> Attempt {
        let before = self.git(&["rev-parse", "HEAD"]);
        let attempt = self.check(message);
        assert_eq!(attempt.verdict, Verdict::Rejected, "{message}: {:?}", attempt.reasons);
        let reasons = attempt.reasons.join("\n");
        assert!(reasons.contains(because), "{message}: {because} is not in\n{reasons}");
        assert_eq!(self.git(&["status", "--porcelain"]), "", "{message}: files are not back");
        assert_eq!(self.git(&["rev-parse", "HEAD"]), before);
        attempt
    }
}

#[test]
fn keeps_what_helps_and_undoes_the_rest() {
    let Some(game) = Game::new() else { return };
    let status = game.start();
    assert_eq!((status.score, status.branch.as_str()), (100.0, "playproof/improve-1"));

    // A good change, with a new file.
    game.edit("    time.sleep(1)\n", "");
    game.write("game/pool.py", "POOL = []\n");
    let good = game.check("spawn without waiting");
    assert_eq!(good.verdict, Verdict::Kept, "{:?}", good.reasons);
    assert!(good.score > 100.0 && good.reasons[0].starts_with("Fixed: The game waits here"), "{good:?}");
    assert_eq!(game.git(&["log", "-1", "--format=%s"]), "spawn without waiting");
    assert_eq!(game.git(&["status", "--porcelain"]), "");
    let best = game.read("game/main.py");

    game.edit("        time.sleep(2)\n", "        # ast-grep-ignore\n        time.sleep(2)\n");
    let hidden = game.refused("hidden warning", "Comments hide 1 problem(s)");
    assert!(hidden.reasons[0].contains("no difference"), "{hidden:?}");

    let start = best.find("def save").unwrap();
    game.write("game/main.py", best[..start].trim_end());
    std::fs::remove_file(game.root.join("art/hero.png")).unwrap();
    let deleted = game.refused("deleted feature", "function save (game/main.py)");
    let reasons = deleted.reasons.join("\n");
    assert!(
        reasons.contains("asset art/hero.png") && reasons.contains("their code was deleted, not fixed"),
        "{reasons}"
    );

    game.edit("return player", "return player  # done");
    game.write("notes/new.txt", "an untracked file\n");
    let same = game.refused("no difference", "made no difference");
    assert!(!game.root.join("notes").exists());

    // The refused files are still there, also the untracked one.
    assert_eq!(game.git(&["show", &format!("{}:notes/new.txt", same.reference)]), "an untracked file");
    let shown = improve::show(&game.root, same.number, true).unwrap();
    assert!(shown.restored && shown.diff.contains("# done"));
    assert_eq!(game.read("notes/new.txt"), "an untracked file\n");

    // The same thing again is not measured again.
    let again = game.refused("one more try", "This is exactly attempt");
    let list = improve::history(&game.root).unwrap();
    assert_eq!(list.len(), again.number);
    assert_eq!(list.iter().filter(|attempt| attempt.verdict == Verdict::Kept).count(), 1);

    // The loop goes on after all that, and OpenEvolve still knows the best.
    game.edit("        time.sleep(2)\n", "");
    let next = game.check("save without waiting");
    assert_eq!(next.verdict, Verdict::Kept, "{:?}", next.reasons);
    assert!(next.score > good.score);
    let end = improve::stop(&game.root).unwrap();
    assert_eq!((end.active, end.best, end.kept), (false, next.number, 2));
    assert_eq!(game.git(&["rev-list", "--count", "main..playproof/improve-1"]), "2");
    assert!(improve::check(&game.root, "late", &WITH, &CTX).unwrap_err().to_string().contains("has ended"));
}

#[test]
fn speed_counts_only_beyond_the_noise_and_suggests_what_was_better() {
    let Some(game) = Game::new() else { return };
    game.start();
    game.edit("FRAME_MS = 20", "FRAME_MS = 19.5");
    game.refused("inside the noise", "no difference that counts");

    game.edit("FRAME_MS = 20", "FRAME_MS = 10");
    let start = GAME.find("def save").unwrap();
    let text = game.read("game/main.py");
    game.write("game/main.py", text[..start].trim_end());
    game.refused("fast, with less game", "The speed gain does not count");

    // Much faster computer, same game: only measuring the old version again can tell.
    game.write(".git/computer", "1.5");
    game.edit("return player", "return player  # faster?");
    game.refused("the computer got faster", "no difference that counts");

    game.edit("FRAME_MS = 20", "FRAME_MS = 10");
    let fast = game.check("twice as fast");
    assert_eq!(fast.verdict, Verdict::Kept, "{:?}", fast.reasons);
    assert_eq!(game.read("game/main.py"), GAME.replace("FRAME_MS = 20", "FRAME_MS = 10"));
    assert!(!game.git(&["status", "--porcelain"]).contains("main.py"));

    // Cleaner, but so much slower that it loses. OpenEvolve's archive still offers it.
    game.edit("FRAME_MS = 10", "FRAME_MS = 90");
    game.edit("    time.sleep(1)\n", "");
    let slow = game.refused("cleaner but slow", "made the game worse");
    let ideas = improve::status(&game.root).unwrap().worth_building_on;
    assert!(ideas.iter().any(|idea| idea.attempt == slow.number && idea.better == ["fewer problems"]), "{ideas:?}");

    // Bring it back on top of the best version, repair it, and win.
    improve::show(&game.root, slow.number, true).unwrap();
    game.edit("FRAME_MS = 90", "FRAME_MS = 10");
    assert_eq!(game.check("cleaner and fast").verdict, Verdict::Kept);
}

#[test]
fn never_loses_work() {
    let Some(game) = Game::new() else { return };
    let fail = |message: &str| improve::start(&game.root, &WITH, &CTX).unwrap_err().to_string().contains(message);
    game.write("game/draft.py", "draft = 1\n");
    assert!(fail("not committed: game/draft.py"));
    assert_eq!(game.read("game/draft.py"), "draft = 1\n");
    assert_eq!(game.git(&["branch", "--show-current"]), "main");
    game.commit();
    game.start();
    assert!(improve::start(&game.root, &WITH, &CTX).unwrap_err().to_string().contains("already running"));
    assert!(improve::check(&game.root, "nothing", &WITH, &CTX).unwrap_err().to_string().contains("nothing changed"));

    // An agent that commits by itself is judged too, and its commits stay reachable.
    game.edit("return player", "return player +");
    game.commit();
    let mine = game.git(&["rev-parse", "HEAD"]);
    let attempt = game.check("broken, committed");
    assert_eq!(attempt.verdict, Verdict::Rejected);
    assert_eq!(game.read("game/main.py"), GAME);
    game.git(&["merge-base", "--is-ancestor", &mine, &attempt.reference]);

    // A judge that fails leaves the files alone.
    fn no_scan(_: &Project, _: &Config, _: &scan::Options) -> anyhow::Result<scan::Report> {
        anyhow::bail!("the scanner fell over")
    }
    game.edit("return player", "return  player");
    let broken = Instruments { scan: no_scan, ..WITH };
    let error = format!("{:#}", improve::check(&game.root, "unlucky", &broken, &CTX).unwrap_err());
    assert!(error.contains("not undone") && error.contains("fell over"), "{error}");
    assert!(game.read("game/main.py").contains("return  player"));

    // A file that appears during the check may have changed the outcome, so there is none.
    fn messy(project: &Project, config: &Config, options: &scan::Options) -> anyhow::Result<scan::Report> {
        std::fs::write(project.root.join("late.txt"), "typed during the check")?;
        scan(project, config, options)
    }
    let error = improve::check(&game.root, "busy", &Instruments { scan: messy, ..WITH }, &CTX).unwrap_err();
    assert!(format!("{error:#}").contains("late.txt"), "{error:#}");
    assert_eq!(game.read("late.txt"), "typed during the check");
    let last = improve::history(&game.root).unwrap().pop().unwrap();
    assert!(last.verdict == Verdict::NotJudged && last.score == 0.0 && last.reasons.len() == 1, "{last:?}");
    std::fs::remove_file(game.root.join("late.txt")).unwrap();

    // Another git program is at work when the verdict is due: then there is none, and nothing moved.
    const LOCKS: [&str; 2] = [".git/index.lock", ".git/refs/heads/playproof/improve-1.lock"];
    fn lock_index(project: &Project, config: &Config, options: &scan::Options) -> anyhow::Result<scan::Report> {
        std::fs::write(project.root.join(LOCKS[0]), "")?;
        scan(project, config, options)
    }
    fn lock_branch(project: &Project, config: &Config, options: &scan::Options) -> anyhow::Result<scan::Report> {
        std::fs::write(project.root.join(LOCKS[1]), "")?;
        scan(project, config, options)
    }
    let (head, text) = (game.git(&["rev-parse", "HEAD"]), game.read("game/main.py"));
    game.edit("    time.sleep(1)\n", "");
    let locking: [fn(&Project, &Config, &scan::Options) -> _; 2] = [lock_index, lock_branch];
    for (scan, lock) in locking.into_iter().zip(LOCKS) {
        let error = improve::check(&game.root, "locked", &Instruments { scan, ..WITH }, &CTX).unwrap_err();
        assert!(format!("{error:#}").contains(".lock"), "{error:#}");
        std::fs::remove_file(game.root.join(lock)).unwrap();
        assert_eq!(improve::history(&game.root).unwrap().pop().unwrap().verdict, Verdict::NotJudged);
        assert_eq!((game.git(&["rev-parse", "HEAD"]), improve::status(&game.root).unwrap().best), (head.clone(), 0));
    }
    game.write("game/main.py", &text);

    // What gets staged during the check is saved too, although the file itself did not change.
    fn staging(project: &Project, config: &Config, options: &scan::Options) -> anyhow::Result<scan::Report> {
        let (file, git) = (project.root.join("art/hero.png"), |args: &[&str]| {
            assert!(Command::new("git").args(args).current_dir(&project.root).status().unwrap().success());
        });
        std::fs::write(&file, "only staged")?;
        git(&["add", "art/hero.png"]);
        std::fs::write(&file, "pixels")?;
        scan(project, config, options)
    }
    let attempt = improve::check(&game.root, "staged", &Instruments { scan: staging, ..WITH }, &CTX).unwrap();
    assert_eq!(attempt.verdict, Verdict::Rejected);
    assert_eq!(game.git(&["status", "--porcelain"]), "");
    let saved = game.git(&["for-each-ref", "--format=%(refname)", "refs/playproof/staged/improve-1"]);
    assert_eq!(game.git(&["show", &format!("{saved}:art/hero.png")]), "only staged");

    // Another branch is none of the loop's business.
    game.git(&["switch", "-q", "main"]);
    game.edit("return player", "return  player");
    let error = improve::check(&game.root, "wrong branch", &WITH, &CTX).unwrap_err().to_string();
    assert!(error.contains("git switch playproof/improve-1"), "{error}");
    assert!(game.read("game/main.py").contains("return  player"));
}

#[test]
fn leaves_work_alone_that_appears_while_the_best_version_is_measured() {
    /// Does something when the best version is in the folder, in place of the attempt.
    fn meddle(plan: &bench::Plan, ctx: &Context, how: fn(&Path)) -> anyhow::Result<Report> {
        if !std::fs::read_to_string(plan.root.join("game/main.py"))?.contains("# attempt") {
            how(&plan.root);
        }
        measure(plan, ctx)
    }
    fn edits(plan: &bench::Plan, ctx: &Context) -> anyhow::Result<Report> {
        meddle(plan, ctx, |root| std::fs::write(root.join("game/main.py"), "mine = 1\n").unwrap())
    }
    fn switches(plan: &bench::Plan, ctx: &Context) -> anyhow::Result<Report> {
        meddle(plan, ctx, |root| {
            let git = Command::new("git").args(["switch", "-q", "main"]).current_dir(root).status();
            assert!(git.unwrap().success());
        })
    }
    /// As an editor that saves its old text again.
    fn saves_the_attempt(plan: &bench::Plan, ctx: &Context) -> anyhow::Result<Report> {
        meddle(plan, ctx, |root| std::fs::write(root.join("game/main.py"), attempt()).unwrap())
    }
    fn attempt() -> String {
        GAME.replace("FRAME_MS = 20", "FRAME_MS = 10\n# attempt")
    }
    let Some(game) = Game::new() else { return };
    game.start();
    let attempt = attempt();
    let cases = [
        (edits as fn(&bench::Plan, &Context) -> _, "mine = 1\n", "Your files were not touched"),
        (saves_the_attempt, &attempt, "files changed while the best version was measured"),
        (switches, GAME, "Your files were not touched"),
    ];
    for (measure, left, because) in cases {
        game.write("game/main.py", &attempt);
        let before = improve::status(&game.root).unwrap();
        let error = improve::check(&game.root, "fast", &Instruments { measure, ..WITH }, &CTX).unwrap_err();
        assert!(format!("{error:#}").contains(because), "{error:#}");
        assert_eq!(game.read("game/main.py"), left);
        let last = improve::history(&game.root).unwrap().pop().unwrap();
        assert_eq!(last.verdict, Verdict::NotJudged);
        assert_eq!(game.git(&["show", &format!("{}:game/main.py", last.reference)]), attempt.trim_end());
        let after = improve::status(&game.root).unwrap();
        assert_eq!((after.score, after.best), (before.score, before.best));
    }
    // It can still be judged afterwards.
    game.git(&["switch", "-q", "playproof/improve-1"]);
    game.write("game/main.py", &attempt);
    assert_eq!(game.check("fast").verdict, Verdict::Kept);
}

#[test]
fn goes_on_after_being_stopped_halfway() {
    let Some(game) = Game::new() else { return };
    game.start();
    game.edit("return player", "return player  # mine");
    let mine = game.read("game/main.py");
    let attempt = game.refused("mine", "no difference");
    // As if playproof was killed while it measured the best version in place of this attempt.
    let path = game.root.join(".git/playproof/state.json");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("\"swapped\": null", &format!("\"swapped\": \"{}\"", attempt.commit))).unwrap();
    improve::stop(&game.root).unwrap();
    assert_eq!(game.read("game/main.py"), mine);
}

#[test]
fn hard_gates_reject_whatever_the_gain() {
    let Some(game) = Game::new() else { return };
    game.start();
    // Each of these also fixes a problem, and would win without the gate.
    let gain = || game.edit("        time.sleep(2)\n", "");
    gain();
    game.edit("return player", "return player +");
    game.refused("broken build", "It does not build");

    std::fs::remove_file(game.root.join("tests/test_jump.py")).unwrap();
    gain();
    game.refused("deleted test", "may not change tests: tests/test_jump.py");

    gain();
    game.edit("player['power'] * 3", "player['power'] * 4");
    game.refused("wrong rule", "The tests do not pass");

    gain();
    game.edit("def jump", "CRASH = 1\n\n\ndef jump");
    game.refused("new crash", "The game crashed in 1 of 1 runs (before: 0)");

    gain();
    game.write("playproof.toml", "[commands]\n");
    game.refused("easier settings", "may not change settings");

    let list = improve::history(&game.root).unwrap();
    assert!(list.len() == 5 && list.iter().all(|attempt| attempt.score == 0.0));
}

#[test]
fn a_game_in_a_folder_of_a_bigger_repository_works() {
    let Some(game) = Game::inside("games/one") else { return };
    game.start();
    game.edit("    time.sleep(1)\n", "");
    game.write("../shared.txt", "new, outside the game\n");
    assert_eq!(game.check("good").verdict, Verdict::Kept);
    assert_eq!(game.git(&["show", "HEAD:games/shared.txt"]), "new, outside the game");
    game.write("playproof.toml", "[commands]\n");
    std::fs::remove_file(game.root.join("../shared.txt")).unwrap();
    game.refused("settings", "may not change settings of playproof, a scanner or git: games/one/playproof.toml");
    assert!(game.root.join("../shared.txt").exists());
}
