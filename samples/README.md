# Sample games

One small game for each engine, with planted problems. `expected.json` lists them: the file, the line, what is wrong, and the rule that should find it. `"rule": null` marks a mistake in the game's own logic, such as a wrong comparison, that no rule can know. They keep the recall honest.

`cargo test --test scan -- --nocapture` scans them all and prints how many problems were found, and how many findings were false alarms. The games are only read, never built.
