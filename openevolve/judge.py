"""Keeps playproof's attempts in OpenEvolve's own ProgramDatabase, and asks it which one is best.

playproof runs this file with `uv run --with openevolve==0.4.3`. It uses no LLM, no key and no network.
Usage: judge.py <request.json>. The answer is one JSON value on stdout.
"""

import json
import logging
import sys

# What sets versions of a game apart, besides their score. OpenEvolve keeps the best attempt of each kind:
# a tidy but slow one and a fast but messy one both stay available to build on.
DIMENSIONS = {
    "problems": ("fewer problems", -1),
    "speed": ("faster", 1),
    "changed_lines": ("a smaller change", -1),
}


def open_database(path):
    from openevolve.config import DatabaseConfig
    from openevolve.database import ProgramDatabase

    config = DatabaseConfig(
        num_islands=1,  # islands are for many workers, and here one agent works at a time
        archive_size=50,
        feature_dimensions=list(DIMENSIONS),
        log_prompts=False,
        novelty_llm=None,
        embedding_model=None,
    )
    database = ProgramDatabase(config)
    if path:
        database.load(path)
    return database


def add(database, item):
    from openevolve.database import Program

    parent = None
    if item.get("parent"):
        # OpenEvolve forgets an attempt once a better one of the same kind exists.
        parent = database.get(item["parent"]) or database.get_best_program()
    metrics = dict(item["metrics"])
    if item.get("error"):
        # OpenEvolve ranks anything with an error text below everything that worked.
        metrics["error"] = item["error"]
    for name in DIMENSIONS:
        # A version that did not build was never measured. It is filed next to the one it was made from.
        metrics.setdefault(name, parent.metrics[name] if parent else 0.0)
    database.add(
        Program(
            id=item["id"],
            code=item["code"],
            changes_description=item["message"],
            language="diff",
            parent_id=parent.id if parent else None,
            generation=parent.generation + 1 if parent else 0,
            metrics=metrics,
        ),
        iteration=item["iteration"],
    )


def suggest(database, kept):
    """Attempts in the archive that were not kept, but beat the best one at something."""
    from openevolve.utils.metrics_utils import is_failed_evaluation

    best = database.get_best_program()
    found = []
    for program in database.get_top_programs(n=len(database.programs)):
        if program.id in kept or program.id not in database.archive or is_failed_evaluation(program.metrics):
            continue
        better = [
            words
            for name, (words, sign) in DIMENSIONS.items()
            if name != "changed_lines" and sign * (program.metrics[name] - best.metrics[name]) > 1e-9
        ]
        if better:
            found.append({"id": program.id, "better": better})
    return found[:3]


def main():
    with open(sys.argv[1], encoding="utf-8") as file:
        request = json.load(file)
    logging.disable(logging.CRITICAL)
    database = open_database(request.get("load"))
    answer = {"best": None, "ranking": [], "suggestions": []}
    if request.get("add"):
        add(database, request["add"])
        database.save(request["save"])
        answer = {
            "best": database.get_best_program().id,
            "ranking": [program.id for program in database.get_top_programs(n=10)],
            "suggestions": suggest(database, set(request["kept"])),
        }
    print(json.dumps(answer))


if __name__ == "__main__":
    main()
