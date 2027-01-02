"""An OpenEvolve evaluator that scores one file of a game with playproof.

OpenEvolve writes new versions of the file, and `evaluate(program_path)` says how good each one is.
Set PLAYPROOF_GAME (the game's folder) and PLAYPROOF_FILE (the file to improve, from that folder),
or pass them as `evaluator_args: {game: ..., file: ...}` in OpenEvolve's config. See README.md here.

The game's own folder is never changed: every version is tried in a copy.
"""

import atexit
import json
import os
import shutil
import subprocess
import tempfile
import threading
from pathlib import Path

from openevolve.evaluation_result import EvaluationResult

# Good `feature_dimensions` for OpenEvolve's database: both are always in the metrics.
DIMENSIONS = ("problems", "speed")

_lock = threading.Lock()
_games = {}


class Game:
    """A copy of the game, and the score of the version it started with."""

    def __init__(self, folder, file):
        self.source = Path(folder).resolve()
        self.file = Path(file)
        if self.file.is_absolute() or ".." in self.file.parts or not (self.source / self.file).is_file():
            raise ValueError(f"PLAYPROOF_FILE must name a file inside {self.source}, and {file} does not")
        self.work = Path(tempfile.mkdtemp(prefix="playproof-openevolve-"))
        atexit.register(shutil.rmtree, self.work, ignore_errors=True)
        # The untouched copy tells playproof which features a version lost.
        self.before, self.game = self.work / "before", self.work / "game"
        for copy in (self.before, self.game):
            shutil.copytree(self.source, copy, symlinks=True, ignore=shutil.ignore_patterns(".git"))
        self.baseline = self.work / "baseline.json"
        result = self.score()
        if not result.get("scan"):
            raise RuntimeError("the game must build and pass its tests first: " + " ".join(result["reasons"]))
        self.baseline.write_text(json.dumps(result), encoding="utf-8")
        self.start = result["metrics"]

    def score(self, *args):
        program = os.environ.get("PLAYPROOF") or shutil.which("playproof")
        if not program:
            raise RuntimeError("playproof is not on PATH. Set PLAYPROOF to the full path of the program")
        command = [program, "score", str(self.game), "--json", *map(str, args)]
        done = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8")
        if done.returncode not in (0, 1):  # 1 is a clear "no", anything else is trouble
            raise RuntimeError(f"playproof failed: {done.stderr.strip()[-2000:]}")
        return json.loads(done.stdout)

    def judge(self, program_path):
        target = self.game / self.file
        # A link in the copy can lead back to the real game, which must stay as it is.
        if target.is_symlink() or not target.resolve().is_relative_to(self.game.resolve()):
            raise ValueError(f"{self.file} is behind a link, so a new version of it would not stay in the copy")
        shutil.copyfile(program_path, target)
        return self.score("--baseline", self.baseline, "--before", self.before)


def evaluate(program_path, game=None, file=None):
    """Scores the version of the file at `program_path`. The version OpenEvolve started with scores 100."""
    game = game or os.environ.get("PLAYPROOF_GAME")
    file = file or os.environ.get("PLAYPROOF_FILE")
    if not game or not file:
        raise ValueError("set PLAYPROOF_GAME to the game's folder and PLAYPROOF_FILE to the file to improve")
    # One copy of the game, so one version at a time. Two games at once would also disturb each other's speed.
    with _lock:
        key = (str(game), str(file))
        if key not in _games:
            _games[key] = Game(game, file)
        result = _games[key].judge(program_path)
        start = _games[key].start

    metrics = dict(result["metrics"])
    for name in DIMENSIONS:
        # A version that does not build was never scanned or measured, but OpenEvolve needs a place to file it.
        metrics.setdefault(name, start[name])
    reasons = "\n".join(result["reasons"])
    if not result["valid"]:
        metrics["combined_score"] = 0.0
        metrics["error"] = result["reasons"][0]  # OpenEvolve ranks this below everything that worked
    # OpenEvolve shows artifacts to the LLM, so it learns why.
    return EvaluationResult(metrics=metrics, artifacts={"playproof": reasons} if reasons else {})
