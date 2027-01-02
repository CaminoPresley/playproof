# Rules

Each file holds [ast-grep rules](https://ast-grep.github.io/reference/yaml.html), split by `---`. To add one, add it to a file here. A new file also needs a line in `FILES` in `src/scan/rules.rs`.

`severity`: `error` is high, `warning` is medium, `info` is low. `message` says what goes wrong in the game, `note` says how to fix it. Our own fields are under `metadata`:

- `category`: `race`, `bug` or `performance`.
- `scope` (optional): how often the code must run to be reported.
  - `always`: every frame or physics step, with no condition in front.
  - `frame`: the same, also behind an ordinary condition. A key press or a timer makes code rare, and then it is quiet.
  - `render`: like `frame`, without fixed physics steps.
  - `fixed`: only in fixed physics steps.
  - `often`: in a frame or physics step, behind any condition.
- `bad` and `good`: code the rule must find, and code it must leave alone. `cargo test` checks both.

JavaScript rules also read TypeScript. GameMaker Language has no parser we can use, so `gamemaker/gml.yml` holds plain-text rules in a form of its own: see `src/scan/text.rs`.

Before you add a rule, run it on a few real games. One false alarm costs more trust than one missed bug.
